"""`fprime-gk run --deployment <build artefact directory>`: one command starts the GDS and the flight
application, everything the run writes is in its run directory, and Ctrl-C stops both."""
import os
import signal
import subprocess

import pytest

from lib.gds import Gds
from lib.process import wait_for

CONTENT = bytes(range(256)) * 8


def test_one_command_starts_and_stops_the_gds_and_the_application(groundkit_bin, ref_bin, out):
    # <deployment>/bin/Ref
    deployment = os.path.dirname(os.path.dirname(ref_bin))
    with open(f"{out}/down-source.bin", "wb") as file:
        file.write(CONTENT)
    # With the default action for SIGINT, whatever this check itself was started with.
    gds = Gds(groundkit_bin, out, "--deployment", deployment, "--logs", "logs",
              preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL))

    def applications():
        """The processes running the Ref of the deployment on the link of this check."""
        found = []
        for pid in filter(str.isdigit, os.listdir("/proc")):
            try:
                with open(f"/proc/{pid}/cmdline", "rb") as file:
                    arguments = file.read().split(b"\0")
            except OSError:
                continue
            if arguments[0].decode() == ref_bin and str(gds.link_port).encode() in arguments:
                found.append(int(pid))
        return found

    try:
        gds.wait_for_telemetry()
        run = gds.run_dir()
        # The dictionary and the application are found in the directory; the output of the application is kept.
        assert len(applications()) == 1
        assert gds.client.dictionary()["metadata"]["deploymentName"] == "Ref.Ref"
        assert os.path.getsize(f"{run}/app.log") > 0
        # Where the application runs is said at startup, and by `check` before anything starts.
        runs_in = f"{ref_bin}\n  runs in {os.path.realpath(out)}\n"
        with open(f"{out}/fprime-gk.log") as log:
            assert f"application: {ref_bin} runs in {os.path.realpath(out)}\n" in log.read()
        checked = subprocess.run([groundkit_bin, "check", "--deployment", deployment], capture_output=True, text=True, cwd=out)
        assert checked.returncode == 0 and f"application: {runs_in}" in checked.stdout, checked

        # Everything the run writes is in its run directory, a downlinked file included.
        gds.send("FileHandling.fileDownlink.SendFile", "down-source.bin", "down.bin")
        wait_for("the downlinked file", lambda: os.path.exists(f"{run}/files/downlink/down.bin"), 60)
        with open(f"{run}/files/downlink/down.bin", "rb") as file:
            assert file.read() == CONTENT
        # The application runs where the GDS was started and keeps its own files there (DpCat).
        assert set(os.listdir(out)) == {"down-source.bin", "fprime-gk.log", "logs", "DpCat"}
        assert {"app.log", "files", "gk-run.db", "raw.log"} <= set(os.listdir(run))

        storage = gds.client.status()["storage"]
        assert storage["state"] == "ok" and storage["unstored"] == 0 and storage["gap"] is None, storage
        assert storage["size_bytes"] >= os.path.getsize(f"{run}/gk-run.db") > 0 and storage["free_bytes"] > 0, storage
        assert storage["low_space"] is False, storage
        assert gds.client.status()["application"] == {"state": "running", "exit_code": None, "signal": None}

        gds.process.send_signal(signal.SIGINT)
        assert gds.process.wait(timeout=10) == 0
        wait_for("the end of the application", lambda: not applications(), 5)
    finally:
        gds.stop()


@pytest.mark.parametrize("name", ["SIGTERM", "SIGHUP", "SIGQUIT"])
def test_a_signal_that_ends_the_gds_stops_the_application(groundkit_bin, ref_bin, out, name):
    """Closing the terminal (SIGHUP) or Ctrl-\\ (SIGQUIT) stops the GDS as SIGTERM does: no application is left."""
    deployment = os.path.dirname(os.path.dirname(ref_bin))
    default = lambda: [signal.signal(s, signal.SIG_DFL) for s in (signal.SIGHUP, signal.SIGQUIT)]
    gds = Gds(groundkit_bin, out, "--deployment", deployment, "--logs", "logs", preexec_fn=default)

    def applications():
        found = []
        for pid in filter(str.isdigit, os.listdir("/proc")):
            try:
                with open(f"/proc/{pid}/cmdline", "rb") as file:
                    arguments = file.read().split(b"\0")
            except OSError:
                continue
            if arguments[0].decode() == ref_bin and str(gds.link_port).encode() in arguments:
                found.append(int(pid))
        return found

    try:
        gds.wait_for_telemetry()
        assert len(applications()) == 1
        gds.process.send_signal(getattr(signal, name))
        assert gds.process.wait(timeout=10) == 0
        wait_for("the end of the application", lambda: not applications(), 5)
        # The run is closed: the database needs no write-ahead log.
        assert "gk-run.db-wal" not in os.listdir(gds.run_dir())
    finally:
        gds.stop()
        for pid in applications():
            os.kill(pid, signal.SIGKILL)
