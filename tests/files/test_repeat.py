"""The same file uplinked many times, each time to a fresh fprime-gk and a fresh Ref connected directly or through a relay.

Ref has no flow control for file packets: its file uplink queue holds 10 and a packet that does not
fit ends Ref with an assert. Every upload must arrive whole, with Ref still running.
"""
import os
import socket
import threading
import time

from lib.gds import Gds
from lib.process import start, stop, wait_for
from transfers import content, read, upload, uplink, write

SIZE = 30_000
# The seconds between two packets: those of the GDS as it is given, named here because the checks below are
# made for this number. Nothing tells the ground that the queue of Ref is full, so the pause is all that keeps
# it from overflowing: Ref stopped for 0.15 s during an upload at 0.01 (`kill -STOP`, or a machine that gives
# it no time, as one that runs the checks may) gets the packets of that time at once and ends on the assert.
# At 0.05 it takes 0.5 s.
SLOW = ["--files-cooldown", "0.05"]
# Three packets at once, as with a pause of 0.01 and a delay of 0.03.
HOLD = 0.15


def relay_to(gds_port):
    """A relay that holds what it reads for HOLD seconds, so Ref gets what was sent in that time at once,
    as it may from a network or a loaded machine. Returns the port Ref connects to."""
    server = socket.create_server(("127.0.0.1", 0))

    def pump(source, sink):
        try:
            while data := source.recv(65536):
                time.sleep(HOLD)  # the delay of the link this relay stands for
                sink.sendall(data)
        except OSError:
            pass
        for end in (source, sink):
            try:
                end.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def run():
        ref, _ = server.accept()
        gds = socket.create_connection(("127.0.0.1", gds_port))
        threading.Thread(target=pump, args=(gds, ref), daemon=True).start()
        pump(ref, gds)

    threading.Thread(target=run, daemon=True).start()
    return server.getsockname()[1]


def once(groundkit_bin, ref_bin, dictionary, out, relay, options=(), size=SIZE):
    """One upload to a fresh GDS and Ref: how it ended, whether Ref has the whole file and still runs."""
    data = content("repeat", size)
    write(f"{out}/local/repeat.bin", data)
    gds = Gds(groundkit_bin, out, "--files-directory", f"{out}/store", *options, dictionary=dictionary)
    ref = None
    try:
        port = relay_to(gds.link_port) if relay else gds.link_port
        ref = start([ref_bin, "-a", "127.0.0.1", "-p", str(port)], f"{out}/ref.log", cwd=out)
        wait_for("the link", lambda: gds.client.get("files/uplink")["link"] == "connected")
        upload(gds, "local/repeat.bin", "--destination", "repeat.bin")
        ended = wait_for("the uplink to end", lambda: uplink(gds, "repeat.bin")["state"] not in ("queued", "transferring")
                         and uplink(gds, "repeat.bin"), 60)

        def whole():
            return os.path.exists(f"{out}/repeat.bin") and read(f"{out}/repeat.bin") == data
        if ended["state"] == "finished":
            # Ref confirmed the file: it writes the last packets after the ground has sent them.
            wait_for("the file on the Ref side", whole, 10)
        with open(f"{out}/ref.log", errors="replace") as file:
            crashed = ref.poll() is not None or "Assert" in file.read()
        return {"state": ended["state"], "crashed": crashed, "equal": whole()}
    finally:
        if ref:
            stop(ref)
        gds.stop()


def test_a_file_arrives_whole_twenty_times_half_of_them_through_a_relay(groundkit_bin, ref_bin, dictionary, out):
    runs = [once(groundkit_bin, ref_bin, dictionary, f"{out}/{n}", n % 2 == 0, SLOW) for n in range(20)]
    bad = [(n, run) for n, run in enumerate(runs) if run["crashed"] or not run["equal"] or run["state"] != "finished"]
    assert not bad, f"{len(bad)} of {len(runs)} uploads went wrong: {bad}"


def test_a_larger_file_is_sent_at_once_without_a_resume(groundkit_bin, ref_bin, dictionary, out):
    runs = [once(groundkit_bin, ref_bin, dictionary, f"{out}/{n}", n % 2 == 0, SLOW, size=100_003) for n in range(3)]
    bad = [run for run in runs if run["crashed"] or not run["equal"] or run["state"] != "finished"]
    assert not bad, f"100003-byte uploads went wrong: {bad}"


def test_only_a_whole_file_is_reported_as_finished(groundkit_bin, ref_bin, dictionary, out):
    """Without the pause between packets the relay may hand Ref more packets than its queue holds, and Ref
    then ends (it depends on the machine): whatever happens, finished is said of a whole file only."""
    for n in range(3):
        run = once(groundkit_bin, ref_bin, dictionary, f"{out}/{n}", True, ["--files-cooldown", "0"])
        assert (run["state"] == "finished") == (run["equal"] and not run["crashed"]), run
