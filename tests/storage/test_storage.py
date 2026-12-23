"""The stock `fprime-gk` with its default storage (SQLite) against a running Ref, on one database:

  1. the GDS is killed (SIGKILL) while records arrive: the database holds every record up to a last one,
     and what is missing after it was answered in the last 200 ms (STO-11);
  2. restarted on the same database: a new run, no sequence number used twice; the history of both runs,
     then the live stream, without a gap or a repeat (STO-4, STO-5);
  3. restarted with a changed dictionary: a warning, and the earlier runs keep their own dictionary and
     their records as decoded at the time (STO-12);
  4. `fprime-gk run --replay <database>`: the runs are served without a link and the file is not changed (STO-14).

Each stage needs the database the stage before left, so this is one test.
"""
import hashlib
import json
import os
import time

import pytest

from fprime_groundkit import ApiError
from lib.gds import CHANNEL, EVENT, Gds, start_ref
from lib.process import free_port, stop, wait_for

NO_OP = "CdhCore.cmdDisp.CMD_NO_OP"
DISPATCHED = "CdhCore.cmdDisp.CommandsDispatched"
# Seconds after which a record answered is in the database whatever happens to the GDS (STO-11).
KEPT_AFTER = 0.2


def increasing(numbers):
    return all(a < b for a, b in zip(numbers, numbers[1:]))


def completions(gds, **query):
    return [r for r in gds.records(EVENT, **query) if r["body"]["name"].endswith("OpCodeCompleted")]


def served(gds):
    """A GDS that only serves `database` is at its last record: the history the command line prints up to the
    cursor is the stored events of the run, not nothing."""
    try:
        stored = list(gds.records(EVENT))
        assert stored and gds.client.cursor() == int(list(gds.records())[-1]["seq"]) == int(gds.client.status()["cursor"])
        printed = gds.cli("events", "--history", "--no-follow", "--json").stdout.splitlines()
        assert sorted(json.loads(line)["seq"] for line in printed) == [r["seq"] for r in stored]
        assert gds.cli("channels", "--history", "--no-follow").stdout
    finally:
        gds.stop()


def test_kill_restart_changed_dictionary_and_replay(groundkit_bin, ref_bin, dictionary, out):
    database, link = f"{out}/gk-run.db", free_port()

    def run(described=dictionary):
        """`fprime-gk run` on the database, with a Ref connected: stopped with `stop_both`."""
        gds = Gds(groundkit_bin, out, "--database", database, dictionary=described, link_port=link)
        gds.ref = start_ref(ref_bin, gds)
        gds.wait_for_telemetry()
        return gds

    def stop_both(gds):
        stop(gds.ref)
        gds.stop()

    # 1. Killed while records arrive.
    gds = run()
    try:
        first_run = gds.client.get("cursor")["run"]
        old_dictionary = gds.client.dictionary()
        gds.send(NO_OP)
        wait_for("the first command to complete", lambda: completions(gds))
        before_kill = gds.records(EVENT)
        # Commands until the kill, so records are arriving when it happens. The command queue of Ref holds
        # 10 messages and Ref asserts when it is full, so 6 are sent when Ref has completed every command
        # before them, however slowly it runs. What Ref completed is read from its counter: a loaded Ref
        # does not send every event, and the next value of a counter replaces one that was not sent.
        answered = {}

        def completed():
            counts = gds.records(CHANNEL, filters=[f"name:eq:{DISPATCHED}"])
            return max((int(r["body"]["value"]) for r in counts), default=0)

        def send(count):
            for _ in range(count):
                seq = int(gds.send(NO_OP)["seq"])
                answered[seq] = time.monotonic()

        end = time.monotonic() + 1.5
        while time.monotonic() < end:
            wait_for("Ref to complete the commands", lambda: completed() == 1 + len(answered))
            send(6)
        # The last 6 are not waited for, which would wait for their commit: they are left the time of STO-11,
        # then 2 more are answered just before the kill.
        aged = max(answered.values()) + KEPT_AFTER
        wait_for("the last commands to be older than what a kill may lose", lambda: time.monotonic() > aged)
        send(2)
        killed = time.monotonic()
        gds.kill()
    finally:
        stop_both(gds)

    # 2. Restarted on the same database and dictionary.
    gds = run()
    try:
        runs = gds.client.get("runs")
        second_run = gds.client.get("cursor")["run"]
        assert [r["run"] for r in runs] == [first_run, second_run]
        first = gds.records(run=first_run)
        numbers = [int(r["seq"]) for r in first]
        assert increasing(numbers)
        # A command is answered when its record has a number, before the commit: those answered just before
        # the kill may be lost. Records are stored in order, so what the kill lost is the end.
        missing = sorted(set(answered) - set(numbers))
        holes = [seq for seq in missing if seq < numbers[-1]]
        assert not holes, f"records before the last stored one are not in the database: {holes[:5]}"
        late = [seq for seq in missing if answered[seq] < killed - KEPT_AFTER]
        assert not late, f"records answered more than {KEPT_AFTER} s before the kill are not in the database: {late}"
        stored_events = {r["seq"] for r in first if r["kind"] == EVENT}
        assert {r["seq"] for r in before_kill} <= stored_events, "records read before the kill are gone"

        first_seq = int(runs[1]["first_seq"])
        assert first_seq > numbers[-1]
        sent = int(gds.send(NO_OP)["seq"])
        wait_for("the command to complete", lambda: completions(gds))
        second = [int(r["seq"]) for r in gds.records()]
        assert second[0] >= first_seq and sent in second and not set(second) & set(numbers)
        assert second == list(range(second[0], second[0] + len(second))), "run 2 skips or repeats a number"

        # History of both runs, then live from where the history ended.
        history = gds.records(run="all")
        cursor = int(history[-1]["seq"])
        with gds.client.stream(after_seq=cursor) as stream:
            gds.send(NO_OP)
            live = []
            for record in stream:
                live.append(record)
                if record["kind"] == EVENT and record["body"]["name"].endswith("OpCodeCompleted"):
                    break
        both = [int(r["seq"]) for r in history + live]
        assert increasing(both), "the history then the stream repeats a record"
        assert [int(r["seq"]) for r in history] == numbers + [n for n in both if first_seq <= n <= cursor]
        assert int(live[0]["seq"]) == cursor + 1 and both[-1] - cursor == len(live), "the stream skips a record"
        assert {r["run"] for r in history} == {first_run, second_run}
        assert not gds.client.status()["warnings"]
        raw_logs = [os.path.join(d, f) for d, _, files in os.walk(f"{out}/logs") for f in files if f.startswith("raw")]
        assert len(raw_logs) == 2 and all(os.path.getsize(f) > 0 for f in raw_logs), raw_logs
    finally:
        stop_both(gds)

    # 3. Restarted with another dictionary.
    with open(dictionary) as file:
        changed = json.load(file)
    changed["metadata"]["projectVersion"] = "changed"
    for event in changed["events"]:
        if event["name"].endswith("NoOpReceived"):
            event["format"] = "A different text"
    with open(f"{out}/changed.json", "w") as file:
        json.dump(changed, file)
    gds = run(f"{out}/changed.json")
    try:
        third_run = gds.client.get("cursor")["run"]
        warnings = gds.client.status()["warnings"]
        assert any("differs from the dictionary of run" in w for w in warnings), warnings
        assert gds.client.get("dictionary", run=first_run) == old_dictionary
        assert gds.client.dictionary()["metadata"]["projectVersion"] == "changed"
        assert gds.client.get("dictionary", run=third_run)["metadata"]["projectVersion"] == "changed"
        gds.send(NO_OP)

        def text(run):
            return {r["body"]["display_text"] for r in gds.records(EVENT, run=run) if r["body"]["name"].endswith("NoOpReceived")}
        wait_for("the event", lambda: text(third_run))
        assert text(third_run) == {"A different text"} and text(first_run) == {"Received a NO-OP command"}
        hashes = [r["dictionary_hash"] for r in gds.client.get("runs")]
        assert hashes[0] == hashes[1] != hashes[2], hashes
        everything = [r["seq"] for r in gds.records(run="all")]
    finally:
        stop_both(gds)

    # 4. The database alone, read-only.
    def digest():
        with open(database, "rb") as file:
            return hashlib.sha256(file.read()).hexdigest()
    before, files = digest(), sorted(os.listdir(out))
    assert "gk-run.db-wal" not in files, "the write-ahead log remains after a GDS that was stopped properly"
    for options in (["--read-only", "--database", database], ["--replay", database]):
        served(Gds(groundkit_bin, out, *options))
    gds = Gds(groundkit_bin, out, "--replay", database)
    try:
        assert [r["run"] for r in gds.client.get("runs")] == [first_run, second_run, third_run]
        assert gds.client.dictionary()["metadata"]["projectVersion"] == "changed"
        assert gds.client.get("dictionary", run=first_run) == old_dictionary
        replayed = [r["seq"] for r in gds.records(run="all")]
        assert replayed[:len(everything)] == everything
        assert gds.client.status()["link"]["state"] != "connected"
        # A refusal says that this GDS replays a run, not that a link is down.
        with pytest.raises(ApiError) as refused:
            gds.send(NO_OP)
        assert (refused.value.status, refused.value.code) == (503, "read_only"), refused.value
        assert "replays a stored run" in refused.value.message, refused.value
        sent = gds.cli("command-send", NO_OP, check=False)
        assert sent.returncode != 0 and "replays a stored run" in sent.stdout + sent.stderr, sent
    finally:
        gds.stop()
    assert digest() == before, "the database changed while it was open read-only"
    # The two files with which SQLite follows a GDS that starts on the database; the log is empty.
    assert sorted(set(os.listdir(out)) - {"gk-run.db-shm", "gk-run.db-wal"}) == files, "files were created beside the database"
    assert os.path.getsize(f"{database}-wal") == 0, "a replay wrote to the write-ahead log"


def test_a_gds_that_only_reads_a_database_refuses_to_switch_the_link(groundkit_bin, dictionary, out):
    """`POST /link` answered `{"enabled": true}` and enabled nothing: there is no link to switch."""
    gds = Gds(groundkit_bin, out, dictionary=dictionary)
    database = f"{gds.run_dir()}/gk-run.db"
    gds.stop()
    for options in (["--read-only", "--database", database], ["--replay", database]):
        gds = Gds(groundkit_bin, out, *options)
        try:
            for enabled in (True, False):
                with pytest.raises(ApiError) as refused:
                    gds.client.post("link", {"enabled": enabled})
                assert (refused.value.status, refused.value.code) == (503, "read_only"), (options, refused.value)
                assert "replays a stored run" in refused.value.message, refused.value
            assert gds.client.status()["link"]["state"] == "disabled"
            # What is wrong with the request is said first, as on a GDS with a link.
            with pytest.raises(ApiError) as refused:
                gds.client.post("link", {"enabled": "yes"})
            assert refused.value.status == 400, refused.value
        finally:
            gds.stop()


def test_a_replay_lists_the_files_of_its_run_and_transfers_none(groundkit_bin, dictionary, out):
    """A run directory replayed from its `gk-run.db`: the files the run downlinked are listed and served from
    `files/downlink` beside it; an upload and the queue are refused as a replay, and nothing is written."""
    gds = Gds(groundkit_bin, out, dictionary=dictionary)
    run = gds.run_dir()
    gds.stop()
    os.makedirs(f"{run}/files/downlink")
    with open(f"{run}/files/downlink/kept.bin", "wb") as file:
        file.write(b"downlinked")
    with open(f"{out}/up.bin", "wb") as file:
        file.write(b"to send")

    def tree():
        # Without the two files with which SQLite follows a GDS that starts on the database.
        return sorted(os.path.join(at, name) for at, _, names in os.walk(run) for name in names
                      if name not in ("gk-run.db-shm", "gk-run.db-wal"))
    before = tree()
    gds = Gds(groundkit_bin, out, "--replay", f"{run}/gk-run.db")
    try:
        assert gds.client.get("files/downlink")["files"] == [{"name": "kept.bin", "size": 10}]
        assert gds.client.download("kept.bin") == b"downlinked"
        assert "kept.bin  10 bytes" in gds.cli("files", "list").stdout
        for path in ("/api/v1/files/uplink?name=up.bin&destination=/tmp/up.bin", "/api/v1/files/uplink/pause",
                     "/api/v1/files/uplink/resume", "/api/v1/files/uplink/cancel-packet",
                     "/api/v1/files/uplink/up-1/cancel"):
            status, body, _ = gds.fetch(path, b"to send", method="POST")
            error = json.loads(body)["error"]
            assert (status, error["code"]) == (503, "read_only") and "replays a stored run" in error["message"], (path, body)
        uplink = gds.cli("file-uplink", f"{out}/up.bin", "/tmp/up.bin", check=False)
        assert uplink.returncode != 0 and "replays a stored run" in uplink.stdout + uplink.stderr, uplink
    finally:
        gds.stop()
    assert tree() == before, "files of the run directory changed under a replay"
