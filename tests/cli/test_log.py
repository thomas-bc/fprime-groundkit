"""`fprime-gk run` keeps its link when its own log cannot be written (LNK-6, LNK-17), and answers and stops when
nobody reads it (LNK-14)."""
import os
import signal
import socket
import struct
import subprocess
from pathlib import Path

from fprime_groundkit import Client

from lib.gds import Gds
from lib.process import adopt, free_port, stop, wait_for


def test_link_survives_a_log_that_cannot_be_written(groundkit_bin, dictionary, out):
    """The reader of standard error goes away (`fprime-gk run 2>&1 | tee`, a launcher that ends), then the
    flight side resets its connection, which the link logs: the link must take the next connection."""
    http, link = free_port(), free_port()
    command = [str(groundkit_bin), "run", "--bind", f"127.0.0.1:{http}", "--dictionary", str(dictionary),
               "--logs", f"{out}/logs", "--comm-tcp-address", f"127.0.0.1:{link}"]
    gds = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, cwd=out, start_new_session=True)
    adopt(gds)
    client = Client(f"http://127.0.0.1:{http}", name="check", check_version=False)

    def link_is(state):
        return client.status()["link"]["state"] == state

    def connect():
        flight = socket.create_connection(("127.0.0.1", link), timeout=5)
        wait_for("the link connected", lambda: link_is("connected"), 10)
        return flight
    try:
        wait_for("fprime-gk to answer", client.version)
        gds.stderr.close()
        for _ in range(2):
            flight = connect()
            # Closed with a reset, as by a flight application that crashed: the read of the GDS fails.
            flight.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
            flight.close()
            wait_for("the link disconnected", lambda: link_is("disconnected"), 10)
        connect().close()
        status = client.status()
        assert status["link"]["error"] is None and gds.poll() is None, status["link"]
    finally:
        stop(gds)


def fill(pipe):
    """Write to the pipe until not one more byte fits: the next write of its other writers waits."""
    os.set_blocking(pipe, False)
    for size in (4096, 1):
        try:
            while True:
                os.write(pipe, b"\n" * size)
        except BlockingIOError:
            pass
    os.set_blocking(pipe, True)


def test_a_log_that_is_not_read_holds_neither_the_api_nor_the_stop(groundkit_bin, dictionary_kept, out):
    """A full pipe, or a terminal stopped with Ctrl-S: a write to it waits, it does not fail."""
    http = free_port()
    command = [str(groundkit_bin), "run", "--bind", f"127.0.0.1:{http}", "--dictionary", str(dictionary_kept),
               "--logs", f"{out}/logs", "--comm-tcp-address", f"127.0.0.1:{free_port()}"]
    unread, log = os.pipe()
    gds = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=log, cwd=out, start_new_session=True)
    adopt(gds)
    client = Client(f"http://127.0.0.1:{http}", name="check", check_version=False)
    try:
        wait_for("fprime-gk to answer", client.version)
        fill(log)
        # Each switch of the link is a line of the log.
        for enabled in (False, True) * 10:
            client.post("link", {"enabled": enabled})
        gds.send_signal(signal.SIGTERM)
        assert gds.wait(timeout=30) == 0
    finally:
        stop(gds)
        os.close(unread)
        os.close(log)


def test_a_log_directory_that_cannot_be_made_is_named(groundkit_bin, dictionary_kept, out):
    """`--logs` under something that is not a directory: the error says which path, not only why."""
    taken = Path(out) / "taken"
    taken.write_text("")
    for logs in (taken / "logs", taken):
        command = [str(groundkit_bin), "run", "--bind", f"127.0.0.1:{free_port()}", "--dictionary", str(dictionary_kept),
                   "--logs", str(logs), "--comm-tcp-address", f"127.0.0.1:{free_port()}"]
        done = subprocess.run(command, capture_output=True, text=True, cwd=out, timeout=30)
        assert done.returncode == 1 and str(taken) in done.stderr, done.stderr


def test_run_says_when_the_link_connects_and_when_it_stops(groundkit_bin, dictionary, out):
    """The output of `run` kept in a file says that the flight software connected, that it went, and that
    the GDS stopped with what it kept: a script reads it there without asking the API."""
    gds = Gds(groundkit_bin, out, dictionary=dictionary)

    def lines(text):
        return [line for line in gds.log_text().splitlines() if text in line]
    try:
        assert not lines("link connected") and not lines("stopped")
        flight = socket.create_connection(("127.0.0.1", gds.link_port), timeout=5)
        connected = wait_for("the line of the connection", lambda: lines("link connected: 127.0.0.1:"), 10)
        assert connected[0].endswith(f":{flight.getsockname()[1]}"), connected
        assert not lines("link disconnected")
        flight.close()
        wait_for("the line of its end", lambda: lines("link disconnected"), 10)
    finally:
        gds.stop()
    assert len(lines("link connected")) == 1 and len(lines("link disconnected")) == 1
    assert gds.log_text().splitlines()[-1] == f"stopped: the run is in {gds.run_dir()}", gds.log_text()
