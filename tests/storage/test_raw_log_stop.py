"""A stop writes the lines the raw log still has queued (LNK-7)."""
import os
import socket

from lib.gds import Gds
from lib.process import wait_for


def test_a_stop_writes_the_raw_log_lines_still_queued(groundkit_bin, dictionary_kept, out):
    """The raw log is written by a thread of its own, behind the link. A stop right after a burst must wait
    for that thread: every byte received is in `raw.log` when the process has ended."""
    gds = Gds(groundkit_bin, out, dictionary=dictionary_kept)
    sent = 0
    try:
        flight = socket.create_connection(("127.0.0.1", gds.link_port), timeout=5)
        wait_for("the link connected", lambda: gds.client.status()["link"]["state"] == "connected", 10)
        chunk = bytes(range(256)) * 256
        for _ in range(256):
            flight.sendall(chunk)
            sent += len(chunk)
        flight.close()
        # The end of the connection is read after its last byte: all of them are given to the raw log.
        wait_for("the link to see the end", lambda: gds.client.status()["link"]["state"] != "connected", 30)
        run_dir = gds.run_dir()
    finally:
        gds.stop()
    received = 0
    with open(os.path.join(run_dir, "raw.log")) as log:
        for line in log:
            _, direction, data = line.split()
            assert direction == "recv", line[:80]
            received += len(data) // 2
    assert received == sent, gds.log_text()[-2000:]
