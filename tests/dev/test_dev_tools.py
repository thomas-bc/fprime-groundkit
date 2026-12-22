"""The tools for work on a bug that the skills `gk-dev-*` name: `scripts/dev-gds.py`, `scripts/page-shot.py`,
and the degraded link of `lib.wire`."""
import json
import os
import signal
import subprocess
import sys
from pathlib import Path

from lib.gds import Gds, start_ref
from lib.process import adopt, steady, stop, wait_for
from lib.wire import Faults, Proxy

ROOT = Path(__file__).resolve().parents[2]
NO_OP = "CdhCore.cmdDisp.CMD_NO_OP"


def dev_gds(groundkit_bin, out, *options, stderr=subprocess.STDOUT):
    """`scripts/dev-gds.py` started; what it wrote to `gds.json`."""
    log = open(f"{out}/dev-gds.log", "wb")
    tool = subprocess.Popen([sys.executable, ROOT / "scripts/dev-gds.py", "--fprime-gk", groundkit_bin, "--out", f"{out}/gds", *options],
                            cwd=ROOT, stdout=log, stderr=stderr, start_new_session=True)
    adopt(tool)

    def state():
        assert tool.poll() is None, Path(f"{out}/dev-gds.log").read_text()
        return os.path.exists(f"{out}/gds/gds.json") and json.loads(Path(f"{out}/gds/gds.json").read_text())

    return tool, wait_for("gds.json", state, 60)


def test_dev_gds_starts_ref_pauses_the_link_and_stops_what_it_started(groundkit_bin, ref_bin, out):
    tool, state = dev_gds(groundkit_bin, out, "--link", "delay=0", "--", "--no-page")
    try:
        assert state["pid"] == tool.pid and all(os.path.exists(state[key]) for key in ("run", "raw_log", "database", "ref_log"))
        cli = [groundkit_bin, "events", "--url", state["url"], "--json", "--history", "--no-follow"]
        events = lambda: subprocess.run(cli, capture_output=True, text=True, check=True).stdout.splitlines()  # noqa: E731
        subprocess.run([groundkit_bin, "command-send", "--url", state["url"], NO_OP], check=True)
        wait_for("the command to complete", lambda: any("OpCodeCompleted" in line for line in events()))
        # Paused: a command is sent and nothing comes back. Resumed: its outcome arrives, nothing was lost.
        tool.send_signal(signal.SIGUSR1)
        held = steady(lambda: len(events()))
        subprocess.run([groundkit_bin, "command-send", "--url", state["url"], NO_OP], check=True)
        tool.send_signal(signal.SIGUSR2)
        wait_for("the events held by the pause", lambda: sum("OpCodeCompleted" in line for line in events()) == 2 and len(events()) > held)
        pids = [tool.pid, *(int(pid) for pid in subprocess.run(["pgrep", "-s", str(tool.pid)], capture_output=True, text=True).stdout.split())]
        tool.send_signal(signal.SIGTERM)
        assert tool.wait(timeout=30) == 0
        wait_for("fprime-gk and Ref to end", lambda: not any(os.path.exists(f"/proc/{pid}") for pid in pids))
    finally:
        stop(tool)


def test_dev_gds_without_link_goes_on_at_the_signals_that_pause_and_resume(groundkit_bin, ref_bin, out):
    # What it says goes to a pipe that is full, so that the second signal arrives while the first is answered.
    read, write = os.pipe()
    tool, state = dev_gds(groundkit_bin, out, "--", "--no-page", stderr=write)
    try:
        pids = [int(pid) for pid in subprocess.run(["pgrep", "-P", str(tool.pid)], capture_output=True, text=True).stdout.split()]
        assert len(pids) >= 2, pids  # fprime-gk, Ref
        os.set_blocking(write, False)
        try:
            while True:
                os.write(write, b" " * 4096)
        except BlockingIOError:
            os.set_blocking(write, True)
        os.close(write)
        # The system call it waits in, after its number: the file 2.
        writes = lambda: Path(f"/proc/{tool.pid}/syscall").read_text().split()[1:2] == ["0x2"]  # noqa: E731
        tool.send_signal(signal.SIGUSR1)
        wait_for("the answer to the first signal to wait for the pipe", writes)
        tool.send_signal(signal.SIGUSR2)
        said = b""
        while said.count(b"no --link: nothing to pause or resume\n") < 2:
            part = os.read(read, 65536)
            assert part, f"dev-gds.py ended with {tool.wait(timeout=30)}: {said.strip().decode()}"
            said += part
        # Each signal is answered with a line, and all three are still there after it.
        left = [pid for pid in pids if os.path.exists(f"/proc/{pid}")]
        assert tool.poll() is None and left == pids, f"dev-gds.py ended with {tool.returncode} and left {len(left)} of the processes it started running"
        subprocess.run([groundkit_bin, "command-send", "--url", state["url"], NO_OP], check=True)
        tool.send_signal(signal.SIGTERM)
        assert tool.wait(timeout=30) == 0
        wait_for("fprime-gk and Ref to end", lambda: not any(os.path.exists(f"/proc/{pid}") for pid in pids))
    finally:
        os.close(read)
        stop(tool)


def test_dev_gds_replays_a_database_and_page_shot_pictures_its_tabs(groundkit_bin, ref_bin, dictionary, out):
    gds = Gds(groundkit_bin, f"{out}/recorded", dictionary=dictionary)
    ref = start_ref(ref_bin, gds)
    try:
        gds.wait_for_telemetry()
        after = gds.client.cursor()
        gds.send(NO_OP)
        gds.wait_for_event("OpCodeCompleted", after)
        database = f"{gds.run_dir()}/gds.db"
    finally:
        stop(ref)
        gds.stop()
    tool, state = dev_gds(groundkit_bin, out, "--replay", database)
    try:
        # A replay is at the last record of the database: the history is the stored events of its last run.
        listed = subprocess.run([groundkit_bin, "events", "--url", state["url"], "--history", "--no-follow"], capture_output=True, text=True)
        assert "OpCodeCompleted" in listed.stdout, listed
        shot = subprocess.run([sys.executable, ROOT / "scripts/page-shot.py", state["url"], "events", "commands", "--dark", "--out", f"{out}/page"],
                              cwd=ROOT, capture_output=True, text=True)
        assert shot.returncode == 0 and shot.stdout.split() == [f"{out}/page/events.png", f"{out}/page/commands.png"], shot
        assert all(os.path.getsize(path) > 10_000 for path in shot.stdout.split())
    finally:
        stop(tool)
    assert Path(database).stat().st_size and not os.path.exists(f"{database}-wal"), "the database given was opened"


def test_dev_gds_replays_the_database_of_a_killed_gds_with_its_log(groundkit_bin, ref_bin, dictionary, out):
    gds = Gds(groundkit_bin, f"{out}/recorded", dictionary=dictionary)
    ref = start_ref(ref_bin, gds)
    try:
        gds.wait_for_telemetry()
        after = gds.client.cursor()
        gds.send(NO_OP)
        gds.wait_for_event("OpCodeCompleted", after)
        database = f"{gds.run_dir()}/gds.db"
    finally:
        stop(ref)
        gds.kill()
    assert os.path.getsize(f"{database}-wal"), "a killed GDS leaves its records in the log"
    tool, state = dev_gds(groundkit_bin, out, "--replay", database)
    try:
        listed = subprocess.run([groundkit_bin, "events", "--url", state["url"], "--history", "--no-follow"], capture_output=True, text=True)
        assert "OpCodeCompleted" in listed.stdout, listed
    finally:
        stop(tool)


def test_a_degraded_link_loses_and_corrupts_bytes_and_the_gds_keeps_decoding(groundkit_bin, ref_bin, dictionary, out):
    gds = Gds(groundkit_bin, out, dictionary=dictionary)
    proxy = Proxy(gds.link_port, Faults(drop=0.05, corrupt=0.2))
    gds.link_port = proxy.port
    ref = start_ref(ref_bin, gds)
    try:
        wait_for("bytes the GDS could not decode", lambda: gds.records(["gds.decode_error", "raw.discarded"], limit=1), 120)
        after = gds.client.cursor()
        wait_for("telemetry after them", lambda: gds.records("fprime.channel", after_seq=after, limit=1), 120)
        gds.healthy()
        assert proxy.downlink
    finally:
        stop(ref)
        gds.stop()
