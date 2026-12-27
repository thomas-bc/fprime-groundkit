#!/usr/bin/env python3
"""Show what the example binary proves (item 4 of the slice), with this script as the flight side.

Usage: check.py <directory of the built binaries> <dictionary> <directory for the database and logs>
"""
import json
import pathlib
import re
import signal
import socket
import struct
import subprocess
import sys
import time
import urllib.error
import urllib.request
import zlib

BIN, DICTIONARY, OUT = sys.argv[1:4]
TIME = bytes([0, 2, 0, 0, 0, 0, 100, 0, 0, 0, 7])


_GIVEN = set()


def free_port():
    """A free port; never the same one twice in this process."""
    while True:
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        if port not in _GIVEN:
            _GIVEN.add(port)
            return port


def run(binary, *args):
    return subprocess.run([f"{BIN}/{binary}", *args], capture_output=True, text=True)


def fprime_frame(packet):
    frame = struct.pack(">II", 0xDEADBEEF, len(packet)) + packet
    return frame + struct.pack(">I", zlib.crc32(frame))


def station_frame(data, station):
    return b"GS" + struct.pack(">BH", station, len(data)) + data


def step(text):
    print(f"  ok: {text}")


# Startup failure on a duplicate registration: both plugins are named.
conflict = run("conflict", "check", "--dictionary", DICTIONARY)
assert conflict.returncode != 0, "the conflicting binary started"
assert "notes" in conflict.stderr and "other-notes" in conflict.stderr and "example.note" in conflict.stderr, conflict.stderr
step(f"duplicate registration stops startup: {conflict.stderr.strip()}")

# The subcommand, and the build without one default plugin.
kinds = run("custom-gds", "kinds")
assert kinds.returncode == 0 and "example.note: A note written by an operator" in kinds.stdout, kinds
assert "fprime.channel" not in kinds.stdout and "fprime.event" in kinds.stdout
step("subcommand `kinds` lists example.note and no channel kind")
check = run("custom-gds", "check", "--dictionary", DICTIONARY, "--framing", "station-fprime")
assert check.returncode == 0, check.stderr
assert "framing: station > fprime" in check.stdout and not re.search(r"^\s*channels \d", check.stdout, re.M), check.stdout
step("`check` shows framing station > fprime and no channels plugin")

http, link = free_port(), free_port()
api = f"http://127.0.0.1:{http}"
gds = subprocess.Popen(
    [f"{BIN}/custom-gds", "run", "--dictionary", DICTIONARY, "--framing", "station-fprime", "--logs", f"{OUT}/logs",
     "--bind", f"127.0.0.1:{http}", "--comm-tcp-address", f"127.0.0.1:{link}"],
    stderr=subprocess.DEVNULL,
)


def call(path, body=None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(api + path, data, {"content-type": "application/json"})
    try:
        with urllib.request.urlopen(request, timeout=5) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


def get(path):
    return json.loads(call(path)[1])


def wait_for(what, condition):
    for _ in range(100):
        try:
            value = condition()
            if value:
                return value
        except (OSError, urllib.error.URLError):
            pass
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for {what}")


try:
    wait_for("the server", lambda: call("/api/v1/version")[0] == 200)
    flight = wait_for("the link", lambda: socket.create_connection(("127.0.0.1", link), timeout=5))
    wait_for("link up", lambda: get("/api/v1/status")["link"]["state"] == "connected")

    # The added framing layer in use, both directions.
    event = bytes([0, 2, 0, 0, 2, 0]) + TIME  # event 512, T.c.NoOp
    flight.sendall(b"noise" + station_frame(fprime_frame(event), 3))
    events = wait_for("the event", lambda: get("/api/v1/records?kind=fprime.event")["records"])
    assert events[0]["body"]["name"] == "T.c.NoOp" and events[0]["meta"] == {"station": "3"}, events
    assert get("/api/v1/records?kind=raw.discarded")["records"], "the noise was not recorded"
    step("downlink through station + fprime framing; station number kept as packet metadata")
    assert call("/api/v1/commands", {"name": "T.c.NO_OP"})[0] == 200
    sent = flight.recv(100)
    assert sent == station_frame(fprime_frame(bytes([0, 0, 0, 0, 1, 0])), 1), sent.hex()
    step("uplink through fprime + station framing")

    # Without the channels plugin: no route, and a channel packet is an unknown packet.
    assert call("/api/v1/channels/definitions")[0] == 404
    flight.sendall(station_frame(fprime_frame(bytes([0, 1, 0, 0, 3, 0]) + TIME + bytes(4)), 3))
    wait_for("the unknown packet", lambda: get("/api/v1/records?kind=gk.unknown_packet")["records"])
    step("built without the channels plugin: its route is absent, its packets are recorded as unknown")

    # The added record kind: stored, and queryable through its route and the record API.
    assert call("/api/v1/notes", {"text": "Antenna stowed", "author": "ops"})[0] == 200
    assert call("/api/v1/notes", {"text": "Pass complete", "author": "lead"})[0] == 200
    # A record is stored after its route answers: the list is waited for.
    wait_for("the two notes", lambda: get("/api/v1/notes") == ["Antenna stowed", "Pass complete"])
    found = get("/api/v1/records?kind=example.note&text=antenna")["records"]
    assert [r["body"]["author"] for r in found] == ["ops"], found
    found = get("/api/v1/records?kind=example.note&filter=author:eq:lead")["records"]
    assert [r["body"]["text"] for r in found] == ["Pass complete"], found
    # More notes than one page of the store holds: the route lists each, the newest too.
    for number in range(999):
        assert call("/api/v1/notes", {"text": f"note {number}"})[0] == 200
    wait_for("the last note", lambda: get("/api/v1/records?kind=example.note&text=note%20998")["records"])
    listed = get("/api/v1/notes")
    assert len(listed) == 1001 and listed[-1] == "note 998", f"{len(listed)} notes listed of 1001, the last {listed[-1]!r}"
    step("record kind example.note stored; queried by its route, by text and by declared field")

    # The tab: listed, and its module and the page shell are served.
    tabs = get("/ui/tabs")
    # The stock plugins of this binary bring their tabs too.
    notes = [t for t in tabs if t["id"] == "notes"]
    assert notes == [{"id": "notes", "title": "Notes", "module": "/ui/plugins/notes/notes.js"}], tabs
    assert b'customElements.define("notes-tab"' in call(notes[0]["module"])[1]
    assert b"/ui/shell.js" in call("/")[1] and b"import(tab.module)" in call("/ui/shell.js")[1]
    step("tab listed by /ui/tabs; its module and the page shell that loads it are served")

    # The contained panic: recorded, shown in the status, and everything else keeps working.
    assert call("/api/v1/notes", {"text": "panic"})[0] == 200
    faults = wait_for("the fault", lambda: get("/api/v1/records?kind=gk.plugin_fault")["records"])
    assert faults[0]["body"]["plugin"] == "faulty", faults
    assert get("/api/v1/status")["plugins"]["faulty"]["fault"]
    assert call("/api/v1/notes", {"text": "Still here"})[0] == 200
    # The answer to a publication is its number; the record is read once it is stored.
    wait_for("the note", lambda: get("/api/v1/notes")[-1] == "Still here")
    assert gds.poll() is None
    step(f"panic contained: {faults[0]['body']['message']!r}; the GDS keeps serving")
finally:
    gds.terminate()
    try:
        gds.wait(timeout=10)
    except subprocess.TimeoutExpired:
        gds.kill()

# The handler of the example ends when the GDS stops: the stop does not wait for it, and writes the text logs.
http, link = free_port(), free_port()
api = f"http://127.0.0.1:{http}"
with open(f"{OUT}/stop.log", "w") as log:
    gds = subprocess.Popen(
        [f"{BIN}/custom-gds", "run", "--dictionary", DICTIONARY, "--framing", "station-fprime",
         "--logs", f"{OUT}/stop-logs", "--bind", f"127.0.0.1:{http}", "--comm-tcp-address", f"127.0.0.1:{link}"],
        stderr=log,
    )
    try:
        wait_for("the GDS", lambda: get("/api/v1/status"))
        assert call("/api/v1/notes", {"text": "before the stop"})[0] == 200
        wait_for("the note", lambda: "before the stop" in get("/api/v1/notes"))
        gds.terminate()
        assert gds.wait(timeout=10) == 0
    finally:
        gds.kill()
stop_log = pathlib.Path(f"{OUT}/stop.log").read_text()
assert "still running" not in stop_log and "are not written" not in stop_log, stop_log
assert list(pathlib.Path(f"{OUT}/stop-logs").glob("*/event.log")), stop_log
step("stop with the handler of the example running: no task aborted, the text logs written")

# LNK-14: plugin code that blocks for ever does not keep the GDS from ending within 5 s of the signal,
# nor the flight application from being stopped. The application here is a script that records its
# process and waits.
STOP_WITHIN = 5.0
pathlib.Path(f"{OUT}/blocking").mkdir(parents=True, exist_ok=True)
application = pathlib.Path(f"{OUT}/blocking/application")
application.write_text('#!/bin/sh\necho $$ > "$0.pid"\nexec tail -f /dev/null\n')
application.chmod(0o755)
pid_file = pathlib.Path(f"{application}.pid")


def running(pid):
    """Whether the process exists and is not a zombie."""
    try:
        return pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0] != "Z"
    except FileNotFoundError:
        return False


def get_and_forget(path):
    try:
        urllib.request.urlopen(api + path, timeout=1)
    except OSError:
        pass


for where, sent in (("handler", signal.SIGTERM), ("route", signal.SIGINT), ("decoder", signal.SIGTERM),
                    ("framing", signal.SIGINT)):
    http, link = free_port(), free_port()
    api = f"http://127.0.0.1:{http}"
    pid_file.unlink(missing_ok=True)
    framing = "blocking" if where == "framing" else "fprime"
    log_file = pathlib.Path(f"{OUT}/blocking/{where}.log")
    with open(log_file, "w") as log:
        gds = subprocess.Popen(
            [f"{BIN}/blocking", "run", "--dictionary", DICTIONARY, "--app", str(application), "--framing", framing,
             "--blocking-in", where, "--logs", f"{OUT}/blocking/logs-{where}", "--bind", f"127.0.0.1:{http}",
             "--comm-tcp-address", f"127.0.0.1:{link}"], stdout=log, stderr=log,
            # With the default action for SIGINT, whatever this check itself was started with: a GDS started
            # ignoring it (a script run with `&`) keeps ignoring it and would not stop.
            preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL))
    try:
        wait_for("the server", lambda: call("/api/v1/version")[0] == 200)
        child = int(wait_for("the application", lambda: pid_file.exists() and pid_file.read_text().strip()))
        if where == "route":
            get_and_forget("/api/v1/blocking")
        if where in ("decoder", "framing"):
            with wait_for("the link", lambda: socket.create_connection(("127.0.0.1", link), timeout=5)) as flight:
                flight.sendall(fprime_frame(struct.pack(">H", 0xB0) + bytes(8)))
                wait_for("the block", lambda: "blocking\n" in log_file.read_text())
        else:
            wait_for("the block", lambda: "blocking\n" in log_file.read_text())
        began = time.monotonic()
        gds.send_signal(sent)
        try:
            gds.wait(timeout=STOP_WITHIN + 10)
        except subprocess.TimeoutExpired:
            pass
        took = time.monotonic() - began
        stopped = wait_for("the application to end", lambda: not running(child))
    finally:
        gds.kill()
        gds.wait()
        if pid_file.exists():
            subprocess.run(["kill", "-9", pid_file.read_text().strip()], capture_output=True)
    # It ended by itself: by the ordinary stop when the runtime could still run it (0), else by the limit (1),
    # which is then not before its time; 2 s over the 5 s of the requirement for a loaded machine to end the
    # process.
    forced = gds.returncode == 1
    assert gds.returncode in (0, 1) and took >= (STOP_WITHIN if forced else 0) and took < STOP_WITHIN + 2, \
        f"blocking {where}: the GDS ended {took:.1f} s after the signal with {gds.returncode}"
    assert stopped
    step(f"plugin code blocking in a {where}: the GDS ended {took:.1f} s after {sent.name}{" (forced)" if forced else ""}; the application was stopped")

# SEC-6: the value of an option declared secret is in nothing the binary prints, serves or writes.
SECRET = "s3cret-of-the-station"
link = free_port()
login = ["--dictionary", DICTIONARY, "--station-login-password", SECRET, "--comm-tcp-address", f"127.0.0.1:{link}"]
check = run("secret", "check", *login)
assert check.returncode == 0, check.stderr
assert "--station-login-password = <set>" in check.stdout, check.stdout
assert SECRET not in check.stdout + check.stderr, check.stdout + check.stderr
# A configuration file that does not parse: the error gives the place of the secret, not its line.
pathlib.Path(f"{OUT}/refused").mkdir(parents=True, exist_ok=True)
for name, line in (("quote", f'password = "{SECRET}'), ("bare", f"password = {SECRET}")):
    pathlib.Path(f"{OUT}/refused/{name}.toml").write_text(f"[plugins.station-login]\n{line}\n")
    refused = run("secret", "check", "--dictionary", DICTIONARY, "--config", f"{OUT}/refused/{name}.toml")
    assert refused.returncode != 0 and "error at line 2, column " in refused.stderr, refused.stderr
    assert SECRET not in refused.stdout + refused.stderr, refused.stderr
http = free_port()
api = f"http://127.0.0.1:{http}"
with open(f"{OUT}/secret.log", "w") as log:
    gds = subprocess.Popen(
        [f"{BIN}/secret", "run", *login, "--logs", f"{OUT}/secret/logs",
         "--bind", f"127.0.0.1:{http}"], stdout=log, stderr=log)
try:
    wait_for("the server", lambda: call("/api/v1/version")[0] == 200)
    # Once a record is stored, the database and the logs have what a run writes.
    with wait_for("the link", lambda: socket.create_connection(("127.0.0.1", link), timeout=5)) as flight:
        flight.sendall(b"noise" * 20)
        wait_for("a stored record", lambda: get("/api/v1/records")["records"])
    served = b"".join(call(path)[1] for path in ("/api/v1/status", "/api/v1/version", "/api/v1/records", "/ui/tabs", "/"))
    assert b"link" in served and SECRET.encode() not in served
finally:
    gds.terminate()
    gds.wait(timeout=10)
written = [path for path in pathlib.Path(OUT).rglob("*") if path.is_file() and "secret" in str(path.relative_to(OUT))]
assert any(path.suffix == ".db" for path in written) and any("logs" in path.parts for path in written), written
leaks = [str(path) for path in written if SECRET.encode() in path.read_bytes()]
assert not leaks, f"the secret is in {leaks}"
step(f"an option declared secret: shown as <set> by `check`, absent from the error of a configuration file that\n"
     f"      does not parse, from the API and from {len(written)} files written")
print("example: all shown")
