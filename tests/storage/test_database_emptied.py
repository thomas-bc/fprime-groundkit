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


@pytest.mark.parametrize("emptied, earlier_run", [("gds.db-wal", False), ("gds.db", False), ("gds.db", True)])
def test_a_database_emptied_during_the_run_is_reported_and_reads_are_refused_as_storage(
    groundkit_bin, dictionary_kept, out, emptied, earlier_run
):
    """`: > gds.db-wal` or `truncate -s 0 gds.db`, on the database of the run or on one given with `--database`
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

        file = database + emptied[len("gds.db"):] if earlier_run else os.path.join(gds.run_dir(), emptied)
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
        assert "storage failed: records are delivered unstored" in gds.log_text()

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
