"""Processes started by a check, free ports, and waiting for a condition instead of sleeping."""
import atexit
import os
import signal
import socket
import subprocess
import time

_GIVEN = set()
_STARTED = []


def free_port():
    """A free port; never the same one twice in this process."""
    while True:
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        if port not in _GIVEN:
            _GIVEN.add(port)
            return port


def wait_for(what, condition, timeout=30.0):
    """The first true value of `condition()`; a connection that is refused counts as not yet."""
    end = time.monotonic() + timeout
    while True:
        try:
            if value := condition():
                return value
        except OSError:
            pass
        if time.monotonic() > end:
            raise TimeoutError(f"timed out after {timeout:g} s waiting for {what}")
        time.sleep(0.05)


def steady(read, quiet=1.0, timeout=60.0):
    """Wait until what `read()` returns is true and has kept one value for `quiet` seconds; return it."""
    end, last, since = time.monotonic() + timeout, None, time.monotonic()
    while time.monotonic() < end:
        value = read()
        if value != last:
            last, since = value, time.monotonic()
        elif value and time.monotonic() - since >= quiet:
            return value
        time.sleep(0.1)
    raise TimeoutError(f"the value keeps moving or stays empty: {last}")


def start(command, log, **options):
    """Start a process in its own group, its output in the file `log`; `stop` ends it and what it started."""
    with open(log, "ab") as file:
        process = subprocess.Popen(command, stdout=file, stderr=subprocess.STDOUT, start_new_session=True, **options)
    _STARTED.append(process)
    return process


def adopt(process):
    """Have `stop_all` end a process that was started elsewhere."""
    _STARTED.append(process)


def _descendants(pid):
    children = subprocess.run(["ps", "-o", "pid=", "--ppid", str(pid)], capture_output=True, text=True).stdout.split()
    return [int(child) for child in children] + [d for child in children for d in _descendants(int(child))]


def _alive(pid):
    try:
        with open(f"/proc/{pid}/stat") as file:
            return file.read().rsplit(")", 1)[1].split()[0] != "Z"
    except OSError:
        return False


def stop(process, patience=10.0):
    """End the process, its group and its descendants, and wait until all of it is gone."""
    if process in _STARTED:
        _STARTED.remove(process)
    pids = [process.pid, *_descendants(process.pid)]

    def signal_all(number):
        try:
            os.killpg(process.pid, number)
        except (ProcessLookupError, PermissionError):
            pass
        for pid in pids:
            try:
                os.kill(pid, number)
            except ProcessLookupError:
                pass

    def gone():
        process.poll()
        return not any(_alive(pid) for pid in pids)

    for number in (signal.SIGTERM, signal.SIGKILL):
        signal_all(number)
        try:
            wait_for("the process to end", gone, patience)
            break
        except TimeoutError:
            pass
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        pass


def stop_all():
    """Stop whatever a check started and did not stop, however the check ended."""
    for process in list(_STARTED):
        stop(process, patience=3.0)


atexit.register(stop_all)
