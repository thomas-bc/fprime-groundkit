"""`event.log`, `channel.log` and `command.log` of a run with Ref (LNK-18): a GDS that stops in order has
written them, a GDS that is killed has not, and `fprime-gk export-logs` writes them from its database, the
write-ahead log of the killed GDS included."""
import json
import os
import signal
import sqlite3
import subprocess

from lib.gds import Gds, flight
from lib.process import wait_for

FILES = {"fprime.event": "event.log", "fprime.channel": "channel.log", "fprime.command": "command.log"}
# More events than a stop has the time to write.
MANY = 300_000
NOT_WRITTEN = "event.log, channel.log and command.log are not written"


def lines(directory):
    """The lines of each of the three files of a directory, by record kind."""
    texts = {}
    for kind, name in FILES.items():
        with open(os.path.join(directory, name)) as file:
            texts[kind] = file.read().splitlines()
    return texts


def stored(database):
    """What the three files of the last run of a database must hold: (flight time, name, identifier) by kind."""
    rows = {kind: [] for kind in FILES}
    reader = sqlite3.connect(f"file:{database}?mode=ro", uri=True)
    try:
        query = (
            "SELECT kind, flight_base, flight_context, flight_seconds, flight_microseconds, id, body FROM records "
            "WHERE run = (SELECT max(run) FROM runs) ORDER BY seq"
        )
        for kind, base, context, seconds, microseconds, identifier, body in reader.execute(query):
            body = json.loads(body)
            if kind in FILES and body.get("outcome", "sent") == "sent":
                flight_time = "" if base is None else f"({base}({context})-{seconds}:{microseconds})"
                rows[kind].append(f"{flight_time},{body['name']},{identifier}")
    finally:
        reader.close()
    return rows


def columns(texts):
    """Columns 2 to 4 of each line: flight time, name, identifier."""
    return {kind: [",".join(line.split(",")[1:4]) for line in text] for kind, text in texts.items()}


def send_and_wait(gds):
    after = gds.client.cursor()
    gds.send("CdhCore.cmdDisp.CMD_NO_OP_STRING", "one, two")
    gds.wait_for_event("OpCodeCompleted", after)
    wait_for("a channel", lambda: gds.records("fprime.channel", limit=1))


def test_a_gds_that_stops_has_written_the_three_files(groundkit_bin, ref_bin, dictionary, out):
    with flight(groundkit_bin, ref_bin, dictionary, out) as gds:
        send_and_wait(gds)
        run_dir = gds.run_dir()
    assert NOT_WRITTEN not in gds.log_text()
    assert sorted(os.listdir(run_dir)) == ["channel.log", "command.log", "event.log", "gk-run.db", "raw.log"]
    texts = lines(run_dir)
    assert columns(texts) == stored(f"{run_dir}/gk-run.db")
    assert all(texts.values()), texts
    assert texts["fprime.command"][0].endswith(',CdhCore.cmdDisp.CMD_NO_OP_STRING,16777217,{"arg1":"one, two"}')
    assert any(line.endswith(",ACTIVITY_HI,Received a NO-OP string=one, two") for line in texts["fprime.event"])


def test_a_gds_that_is_killed_has_no_file_and_export_logs_writes_them_from_its_database(groundkit_bin, ref_bin, dictionary, out):
    with flight(groundkit_bin, ref_bin, dictionary, out) as gds:
        send_and_wait(gds)
        run_dir = gds.run_dir()
        gds.kill()
    database = f"{run_dir}/gk-run.db"
    # Nothing was written at the kill, and what the GDS stored is in the log beside its database.
    assert sorted(os.listdir(run_dir)) == ["gk-run.db", "gk-run.db-shm", "gk-run.db-wal", "raw.log"]
    assert os.path.getsize(f"{database}-wal") > 0

    export = lambda *options: subprocess.run(
        [groundkit_bin, "export-logs", "--database", database, *options], capture_output=True, text=True, timeout=120
    )
    done = export()
    assert done.returncode == 0, done.stderr
    texts = lines(run_dir)
    assert columns(texts) == stored(database)
    assert texts["fprime.command"] and any("NO-OP string=one, two" in line for line in texts["fprime.event"])
    assert [line.split(": ")[1] for line in done.stdout.splitlines()] == [
        f"{len(texts[kind])} lines (run 1)" for kind in FILES
    ]

    # In another directory; a run the database does not have and a directory that is not there are refused.
    os.mkdir(f"{out}/copy")
    assert export("--output", f"{out}/copy", "--run", "1").returncode == 0
    assert lines(f"{out}/copy") == texts
    refused = export("--run", "2")
    assert refused.returncode != 0 and "the database has no run 2" in refused.stderr
    missing = export("--output", f"{out}/missing")
    assert missing.returncode != 0 and f"{out}/missing/event.log.tmp" in missing.stderr
    assert not os.path.exists(f"{out}/missing")


def test_a_stop_with_no_time_for_the_files_ends_without_them_and_without_what_it_began(groundkit_bin, dictionary_kept, out):
    gds = Gds(groundkit_bin, out, dictionary=dictionary_kept)
    run_dir = gds.run_dir()
    # More events than the stop has time to write, stored as the GDS stores them.
    writer = sqlite3.connect(f"{run_dir}/gk-run.db", timeout=60)
    run, last = writer.execute("SELECT max(run), (SELECT coalesce(max(seq), 0) FROM records) FROM runs").fetchone()
    body = json.dumps({"name": "a.b.E", "severity": "ACTIVITY_HI", "display_text": "one event of very many"})
    writer.executemany(
        "INSERT INTO records (seq, run, ground_time, kind, id, raw, meta, body) VALUES (?, ?, 1, 'fprime.event', 16, x'', '{}', ?)",
        ((last + 1_000_000 + n, run, body) for n in range(MANY)),
    )
    writer.commit()
    writer.close()
    gds.process.send_signal(signal.SIGTERM)
    assert gds.process.wait(timeout=60) == 0, gds.log_text()
    # The process has ended: what is there now stays.
    assert sorted(os.listdir(run_dir)) == ["gk-run.db", "raw.log"]
    assert gds.log_text().count(NOT_WRITTEN) == 1, gds.log_text()
