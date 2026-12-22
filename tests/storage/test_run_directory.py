"""A run directory removed during the run is said, not written to in silence (STO-9, LNK-7)."""
import shutil
import socket

from lib.gds import Gds
from lib.process import wait_for

NO_OP = "CdhCore.cmdDisp.CMD_NO_OP"


def test_a_run_directory_removed_during_the_run_is_reported(groundkit_bin, dictionary_kept, out):
    """`rm -rf` of the run directory: the database and the raw log stay open and take what is written, and it
    is lost with them. The status must say that storage failed, the records must be marked not stored, and
    the log must say that the raw log is not written."""
    gds = Gds(groundkit_bin, out, dictionary=dictionary_kept)
    flight = socket.create_connection(("127.0.0.1", gds.link_port), timeout=5)
    try:
        wait_for("the link connected", lambda: gds.client.status()["link"]["state"] == "connected", 10)
        gds.send(NO_OP)
        wait_for("the command stored", lambda: [r for r in gds.records("fprime.command") if r["stored"]], 10)
        assert gds.client.status()["storage"]["state"] == "ok"

        shutil.rmtree(gds.run_dir())
        gds.send(NO_OP)

        def failed():
            return gds.client.status()["storage"]["state"].startswith("failed")
        wait_for("storage reported as failed", failed, 10)
        warnings = gds.client.status()["warnings"]
        assert any(
            w.startswith("storage failed") and "gds.db" in w for w in warnings
        ), warnings
        status = gds.client.status()["storage"]
        assert "gds.db: the file was removed or renamed" in status["state"] and status["unstored"] >= 1, status
        log = gds.log_text()
        assert "storage failed: records are delivered unstored" in log and "raw log not written" in log, log[-2000:]
        assert gds.process.poll() is None
    finally:
        flight.close()
        gds.stop()
