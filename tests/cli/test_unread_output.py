"""Ctrl-C ends a subcommand that follows records while its output is not read (CLI-3)."""
import fcntl
import os
import signal
import subprocess
import termios

import pytest

from lib import fake_gds
from lib.process import adopt, free_port, stop, wait_for

CAPACITY = 4096


def unread(pipe):
    """The bytes waiting in the pipe."""
    return int.from_bytes(fcntl.ioctl(pipe, termios.FIONREAD, bytes(4)), "little")


@pytest.mark.skipif(not hasattr(fcntl, "F_SETPIPE_SZ"), reason="the size of a pipe cannot be set here (macOS)")
@pytest.mark.parametrize("subcommand", ["events", "repl"])
def test_an_interrupt_ends_a_subcommand_whose_output_is_not_read(groundkit_bin, out, subcommand):
    """`fprime-gk events | less`: the records wait for the reader, the interrupt does not."""
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"))
    reader, writer = os.pipe()
    fcntl.fcntl(writer, fcntl.F_SETPIPE_SZ, CAPACITY)
    # With the default action for SIGINT, whatever this check itself was started with.
    process = subprocess.Popen([groundkit_bin, subcommand, "--url", fake.url], stdin=subprocess.DEVNULL, stdout=writer,
                               stderr=subprocess.DEVNULL, cwd=out, start_new_session=True,
                               preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL))
    adopt(process)
    os.close(writer)
    try:
        wait_for("the stream", lambda: fake.streams)
        # More than `events` holds to put in order, and than the pipe takes.
        for _ in range(1200):
            fake.emit(fake_gds.event("A.b.Event", "x" * 200))
        # No room for one more line, of 200 to 300 bytes: the subcommand waits in its write.
        wait_for("a full pipe", lambda: unread(reader) > CAPACITY - 300)
        process.send_signal(signal.SIGINT)
        assert process.wait(timeout=30) == 0
    finally:
        stop(process)
        os.close(reader)
        fake.stop()
