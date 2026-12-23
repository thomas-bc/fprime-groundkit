"""A database or its write-ahead log emptied during the run is said, and no read answers 500 (STO-9, API-7)."""
import os
import socket

import pytest

from fprime_groundkit.client import ApiError
from lib.gds import Gds
from lib.process import wait_for

NO_OP = "CdhCore.cmdDisp.CMD_NO_OP"
COMMAND = "fprime.command"
READS = ["/api/v1/records", "/api/v1/records/latest", "/api/v1/runs", f"/api/v1/records?kind={COMMAND}&after_seq=0"]


def stored(gds):
    return [r for r in gds.records(COMMAND) if r["stored"]]


@pytest.mark.parametrize("emptied, earlier_run", [("gk-run.db-wal", False), ("gk-run.db", False), ("gk-run.db", True)])
def test_a_database_emptied_during_the_run_is_reported_and_reads_are_refused_as_storage(
    groundkit_bin, dictionary_kept, out, emptied, earlier_run
):
    """`: > gk-run.db-wal` or `truncate -s 0 gk-run.db`, on the database of the run or on one given with `--database`
    that holds an earlier run: SQLite takes the commits that follow and cannot read them back. Storage must be
    failed with a warning that names the file, the records since marked not stored, every read refused with
    503 `storage_failed`, and a stream of new records still opened."""
    options = []
    if earlier_run:
        database = f"{out}/kept.db"
        options = ["--database", database]
        first = Gds(groundkit_bin, f"{out}/first", *options, dictionary=dictionary_kept)
        peer = socket.create_connection(("127.0.0.1", first.link_port), timeout=5)
        try:
            wait_for("the link connected", lambda: first.client.status()["link"]["state"] == "connected", 10)
            first.send(NO_OP)
            wait_for("the command stored", lambda: stored(first), 10)
        finally:
            peer.close()
            first.stop()
    gds = Gds(groundkit_bin, out, *options, dictionary=dictionary_kept)
    flight = socket.create_connection(("127.0.0.1", gds.link_port), timeout=5)
    try:
        wait_for("the link connected", lambda: gds.client.status()["link"]["state"] == "connected", 10)
        gds.send(NO_OP)
        wait_for("the command stored", lambda: stored(gds), 10)
        assert gds.client.status()["storage"]["state"] == "ok"
        for path in READS:
            assert gds.fetch(path)[0] == 200, path

        file = database + emptied[len("gk-run.db"):] if earlier_run else os.path.join(gds.run_dir(), emptied)
        os.truncate(file, 0)
        with gds.client.stream(COMMAND) as live:
            gds.send(NO_OP)
            since = next(iter(live))
        assert since["stored"] is False, since

        status = gds.client.status()
        state = status["storage"]["state"]
        assert state.startswith("failed") and f"{file}: the file was made shorter" in state, status
        assert status["storage"]["unstored"] >= 1 and status["storage"]["gap"]["first_seq"] == since["seq"], status
        assert any(w.startswith("storage failed") and file in w for w in status["warnings"]), status
        # The log is written by a thread of its own, after the status is set.
        wait_for("the failure in the log", lambda: "storage failed: records are delivered unstored" in gds.log_text(), 10)

        for path in READS:
            code, body, _ = gds.fetch(path)
            assert code == 503 and b'"storage_failed"' in body and file.encode() in body, (path, code, body)
        # History cannot be read, so a stream that starts in it is refused as the reads are.
        with pytest.raises(ApiError) as refused:
            gds.client.stream(COMMAND, after_seq=0)
        assert (refused.value.status, refused.value.code) == (503, "storage_failed")
        # A stream of the records made from now on reads nothing stored: it is opened and delivers.
        with gds.client.stream(COMMAND) as live:
            gds.send(NO_OP)
            assert next(iter(live))["stored"] is False
        assert gds.process.poll() is None
    finally:
        flight.close()
        gds.stop()


def test_a_wait_for_the_outcome_is_refused_before_the_send_when_storage_cannot_be_read(
    groundkit_bin, dictionary_kept, out
):
    """`command-send --wait` reads what is stored of the earlier sends to know which answer is its own. With a
    storage that refuses the reads it must say so and send nothing: a command sent and then reported as not
    answered would be sent again."""
    gds = Gds(groundkit_bin, out, dictionary=dictionary_kept)
    flight = socket.create_connection(("127.0.0.1", gds.link_port), timeout=5)
    try:
        wait_for("the link connected", lambda: gds.client.status()["link"]["state"] == "connected", 10)
        gds.send(NO_OP)
        wait_for("the command stored", lambda: stored(gds), 10)
        os.truncate(os.path.join(gds.run_dir(), "gk-run.db-wal"), 0)
        gds.send(NO_OP)
        wait_for("storage reported as failed", lambda: gds.client.status()["storage"]["state"].startswith("failed"))
        sent = gds.client.cursor()

        refused = gds.cli("command-send", NO_OP, "--wait", "5", check=False)
        assert refused.returncode == 1 and refused.stdout == "", refused
        assert gds.client.cursor() == sent, "no command was recorded"
        assert "the file was made shorter" in refused.stderr and "was not sent" in refused.stderr, refused
        # Without a wait nothing stored is read, and the command is sent; the cursor moves once it is delivered.
        gds.cli("command-send", NO_OP)
        wait_for("the command recorded", lambda: gds.client.cursor() == sent + 1, 10)
    finally:
        flight.close()
        gds.stop()
