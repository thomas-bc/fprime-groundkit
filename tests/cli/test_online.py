"""The subcommands of `fprime-gk` that talk to a running GDS, against Ref: what they print, where, and how they end."""
import json
import os
import shutil
import socket
import struct
import subprocess
import zlib
from pathlib import Path

import pytest

from fprime_groundkit import ApiError

from lib import fake_gds
from lib.gds import COMMAND, EVENT, Gds, flight
from lib.process import free_port, wait_for

NO_OP = "CdhCore.cmdDisp.CMD_NO_OP"
CONTENT = bytes(range(256)) * 8


@pytest.fixture(scope="module")
def gds(groundkit_bin, ref_bin, dictionary, module_out):
    with flight(groundkit_bin, ref_bin, dictionary, module_out, "--files-directory", f"{module_out}/store") as gds:
        yield gds
        assert gds.process.poll() is None and gds.ref.poll() is None


def test_command_send_sends_or_refuses(gds):
    start = gds.client.cursor()
    done = gds.cli("command-send", NO_OP)
    assert done.stderr == ""
    wait_for("the command record", lambda: len(gds.records(COMMAND, after_seq=start)) == 1)
    done = gds.cli("command-send", "CdhCore.cmdDisp.NOT_A_COMMAND", check=False)
    assert done.returncode == 1 and done.stdout == "" and "NOT_A_COMMAND" in done.stderr
    # A finite literal no F32 holds, and too few arguments: refused, nothing sent.
    for arguments in (["1", "1e400", "1"], ["1"]):
        assert gds.cli("command-send", "CdhCore.cmdDisp.CMD_TEST_CMD_1", "--arguments", *arguments, check=False).returncode != 0
    # A command sent after the refused ones: Ref dispatched these two only.
    gds.cli("command-send", NO_OP)

    def dispatched():
        return [r for r in gds.records(EVENT, after_seq=start) if "OpCodeDispatched" in r["body"]["name"]]
    wait_for("the commands at Ref", lambda: len(dispatched()) == 2)
    wait_for("the completions", lambda: len([r for r in gds.records(EVENT, after_seq=start) if "OpCodeCompleted" in r["body"]["name"]]) == 2)
    assert len(dispatched()) == 2


def test_a_command_takes_a_deadline_of_at_most_ten_seconds(gds):
    """The GDS drops a command it could not write to the link within the deadline; the terminal and the
    Python client give one, and one the GDS does not take is refused with nothing sent."""
    start = gds.client.cursor()
    assert gds.cli("command-send", NO_OP, "--deadline", "2.5").stderr == ""
    assert gds.client.send_command(NO_OP, deadline=5)["entity"]
    wait_for("the two commands", lambda: len(gds.records(COMMAND, after_seq=start)) == 2)
    for seconds in ("11", "-1"):
        done = gds.cli("command-send", NO_OP, "--deadline", seconds, check=False)
        assert done.returncode == 1 and done.stdout == "" and "deadline is a number of seconds above 0 and at most 10" in done.stderr
    with pytest.raises(ApiError) as refused:
        gds.client.send_command(NO_OP, deadline=0)
    assert refused.value.code == "bad_request"
    assert gds.cli("command-send", NO_OP, "--deadline", "1", "--dry-run", check=False).returncode == 2
    assert len(gds.records(COMMAND, after_seq=start)) == 2


def test_command_send_takes_the_members_of_a_structure_as_the_records_print_them(gds):
    """A float that is not finite and an integer of 64 bits are text in a record: `command-send` takes that
    text inside a structure and encodes what the API encodes."""
    name = "Ref.typeDemo.SEND_SCALARS"
    scalars = {member: 0 for member in ("i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64")}
    scalars.update(f32="-Infinity", f64="NaN", i64="-9223372036854775808", u64="18446744073709551615")
    packet = gds.client.send_command(name, [scalars], dry_run=True)["packet"].hex()
    dry = gds.cli("command-send", name, "--dry-run", "--arguments", json.dumps(scalars), check=False)
    assert dry.stdout.strip() == packet, dry.stderr
    # Sent, the record holds the members as they were given.
    start = gds.client.cursor()
    gds.cli("command-send", name, "--arguments", json.dumps(scalars))
    sent = wait_for("the command record", lambda: gds.records(COMMAND, after_seq=start))
    printed = sent[0]["body"]["args"]["scalar_input"]
    assert printed == scalars, sent[0]["body"]
    # What the record prints is taken back.
    again = gds.cli("command-send", name, "--dry-run", "--arguments", json.dumps(printed), check=False)
    assert again.stdout.strip() == packet, again.stderr


def test_command_send_says_how_to_give_an_argument_that_starts_with_a_dash(gds):
    string = NO_OP + "_STRING"
    for before in ([], ["first"]):
        refused = gds.cli("command-send", string, "--dry-run", "--arguments", *before, "-x", check=False)
        assert refused.returncode == 2 and "use '--arguments=-x'" in refused.stderr and "-- -x" not in refused.stderr, refused.stderr
    advised = gds.cli("command-send", string, "--dry-run", "--arguments=-x", check=False)
    assert advised.returncode == 0, advised.stderr
    assert advised.stdout.strip() == gds.client.send_command(string, ["-x"], dry_run=True)["packet"].hex()


def test_command_send_waits_for_what_ref_says_of_the_command(gds):
    start = gds.client.cursor()
    done = gds.cli("command-send", NO_OP, "--wait")
    sent = gds.records(COMMAND, after_seq=start)[-1]
    assert done.stderr == "" and done.stdout.count("\n") == 1
    assert "CdhCore.cmdDisp.OpCodeCompleted" in done.stdout and f"Opcode {sent['id']:#x} completed" in done.stdout

    # The record of the outcome: the completion of this opcode that follows this send, not an earlier one.
    start = gds.client.cursor()
    done = gds.cli("command-send", NO_OP, "--wait", "20", "--json")
    outcome, sent = json.loads(done.stdout), gds.records(COMMAND, after_seq=start)[-1]
    assert outcome["body"]["name"] == "CdhCore.cmdDisp.OpCodeCompleted" and outcome["body"]["args"]["opcode"] == sent["id"]
    assert int(outcome["seq"]) > int(sent["seq"]) > start and sent["entity"]

    # A command Ref fails: the error event, and exit 1.
    done = gds.cli("command-send", "FileHandling.fileManager.RemoveFile", "--arguments", "no-such-file", "false", "--wait", check=False)
    assert done.returncode == 1 and done.stdout.count("\n") == 1 and "CdhCore.cmdDisp.OpCodeError" in done.stdout, done
    # Nothing in the time given: exit 1, and the command was sent all the same.
    start = gds.client.cursor()
    done = gds.cli("command-send", NO_OP, "--wait", "0", check=False)
    assert done.returncode == 1 and done.stdout == "" and done.stderr.endswith("was sent, the flight software said nothing of it in 0 s\n")
    gds.wait_for_event("OpCodeCompleted", start)
    # Nothing is sent to wait for.
    for other in ("--dry-run", "--list"):
        assert gds.cli("command-send", NO_OP, "--wait", other, check=False).returncode == 2


def test_a_wait_takes_the_outcome_of_its_send_among_sends_of_the_same_command(groundkit_bin, out):
    """Two sends of one command before the flight software answers either: it says the first failed, then that
    the second completed. The events name the opcode only; the wait of the second send takes the second."""
    dictionary = json.loads((Path(__file__).resolve().parents[1] / "data/dictionary.json").read_text())
    opcode = {"name": "opcode", "type": {"name": "U32", "kind": "integer", "size": 32, "signed": False}, "ref": False}
    for name, ident in (("OpCodeError", 0x301), ("OpCodeCompleted", 0x302)):
        dictionary["events"].append({"name": f"T.d.{name}", "severity": "COMMAND", "formalParams": [opcode], "id": ident,
                                     "format": name + " {}"})
    Path(out, "dictionary.json").write_text(json.dumps(dictionary))

    def event(ident, seconds):
        packet = struct.pack(">HIHBII", 2, ident, 2, 0, seconds, 0) + struct.pack(">I", 0x100)
        head = struct.pack(">II", 0xDEADBEEF, len(packet)) + packet
        return head + struct.pack(">I", zlib.crc32(head))

    def sends():
        return [r for r in gds.records(COMMAND) if r["body"]["outcome"] == "sent"]

    def link_is_up():
        try:
            return gds.send("T.c.NO_OP")
        except Exception:
            return None

    gds = Gds(groundkit_bin, out, "--framing", "fprime", dictionary=f"{out}/dictionary.json")
    link = socket.create_connection(("127.0.0.1", gds.link_port))
    try:
        wait_for("the link", link_is_up)
        link.sendall(event(0x302, 100))  # the send that found the link up is answered: one send is outstanding below
        wait_for("its completion", lambda: gds.records(EVENT))
        gds.send("T.c.NO_OP")
        command = [gds.binary, "command-send", "--url", gds.url, "T.c.NO_OP", "--wait", "30", "--json"]
        waiting = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, cwd=out)
        wait_for("the second send", lambda: len(sends()) == 3)
        link.sendall(event(0x301, 101) + event(0x302, 102))
        printed, errors = waiting.communicate(timeout=60)
        assert waiting.returncode == 0 and json.loads(printed)["body"]["name"] == "T.d.OpCodeCompleted", (printed, errors)
    finally:
        link.close()
        gds.stop()


def test_a_wait_ends_on_the_opcode_the_flight_software_does_not_know(groundkit_bin, out):
    """A dictionary whose opcodes are not those of the flight software: the dispatcher answers `InvalidCommand`
    and neither `OpCodeCompleted` nor `OpCodeError`. The wait prints it and fails, well before its time."""
    dictionary = json.loads((Path(__file__).resolve().parents[1] / "data/dictionary.json").read_text())
    opcode = {"name": "opcode", "type": {"name": "U32", "kind": "integer", "size": 32, "signed": False}, "ref": False}
    dictionary["events"].append({"name": "T.d.InvalidCommand", "severity": "WARNING_HI", "formalParams": [opcode],
                                 "id": 0x303, "format": "Invalid opcode {} received"})
    Path(out, "dictionary.json").write_text(json.dumps(dictionary))

    def event(ident, value):
        packet = struct.pack(">HIHBII", 2, ident, 2, 0, 100, 0) + struct.pack(">I", value)
        head = struct.pack(">II", 0xDEADBEEF, len(packet)) + packet
        return head + struct.pack(">I", zlib.crc32(head))

    def link_is_up():
        try:
            return gds.send("T.c.NO_OP")
        except Exception:
            return None

    gds = Gds(groundkit_bin, out, "--framing", "fprime", dictionary=f"{out}/dictionary.json")
    link = socket.create_connection(("127.0.0.1", gds.link_port))
    try:
        wait_for("the link", link_is_up)
        link.sendall(event(0x303, 0x100))  # the send that found the link up is answered
        wait_for("its answer", lambda: gds.records(EVENT))
        command = [gds.binary, "command-send", "--url", gds.url, "T.c.NO_OP", "--wait", "30", "--json"]
        waiting = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, cwd=out)
        wait_for("the send", lambda: len([r for r in gds.records(COMMAND) if r["body"]["outcome"] == "sent"]) == 2)
        # Of another opcode: not the answer.
        link.sendall(event(0x303, 0x101) + event(0x303, 0x100))
        printed, errors = waiting.communicate(timeout=20)
        answer = json.loads(printed)["body"]
        assert waiting.returncode == 1 and answer["name"] == "T.d.InvalidCommand" and answer["args"]["opcode"] == 0x100, (printed, errors)
    finally:
        link.close()
        gds.stop()


def test_a_wait_takes_an_outcome_that_storage_did_not_keep(groundkit_bin, out):
    """The run directory is removed: storage has failed, and a record is given once to the streams that are
    open and can not be read again. The wait reads the stream it opened before the send."""
    dictionary = json.loads((Path(__file__).resolve().parents[1] / "data/dictionary.json").read_text())
    opcode = {"name": "opcode", "type": {"name": "U32", "kind": "integer", "size": 32, "signed": False}, "ref": False}
    dictionary["events"].append({"name": "T.d.OpCodeCompleted", "severity": "COMMAND", "formalParams": [opcode],
                                 "id": 0x302, "format": "OpCodeCompleted {}"})
    Path(out, "dictionary.json").write_text(json.dumps(dictionary))

    def completed(seconds):
        packet = struct.pack(">HIHBII", 2, 0x302, 2, 0, seconds, 0) + struct.pack(">I", 0x100)
        head = struct.pack(">II", 0xDEADBEEF, len(packet)) + packet
        return head + struct.pack(">I", zlib.crc32(head))

    def link_is_up():
        try:
            return gds.send("T.c.NO_OP")
        except Exception:
            return None

    def answer(seconds):
        """A completion, once the GDS has numbered it."""
        before = gds.client.cursor()
        link.sendall(completed(seconds))
        wait_for("the completion", lambda: gds.client.cursor() > before)

    gds = Gds(groundkit_bin, out, "--framing", "fprime", dictionary=f"{out}/dictionary.json")
    link = socket.create_connection(("127.0.0.1", gds.link_port))
    try:
        wait_for("the link", link_is_up)
        answer(100)
        wait_for("the completion stored", lambda: [r for r in gds.records(EVENT) if r["stored"]])
        shutil.rmtree(gds.run_dir())
        # A record makes the GDS find it; not a send, which would be outstanding in what is stored of it.
        answer(101)
        wait_for("storage reported as failed", lambda: gds.client.status()["storage"]["state"].startswith("failed"))
        link.setblocking(False)
        while True:  # what the GDS sent until now
            try:
                link.recv(65536)
            except BlockingIOError:
                break
        link.setblocking(True)
        command = [gds.binary, "command-send", "--url", gds.url, "T.c.NO_OP", "--wait", "30", "--json"]
        sends = gds.client.stream(COMMAND)
        waiting = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, cwd=out)
        link.settimeout(30)
        try:
            assert link.recv(65536), "the link is open"
        except TimeoutError:
            waiting.kill()
            raise AssertionError(("the command of the wait did not reach the link", waiting.communicate()))
        # Answered once the GDS has numbered the send: `--wait` reads the events after that number, and the
        # GDS numbers a send after it wrote it to the link.
        with sends:
            assert next(iter(sends))["body"]["outcome"] == "sent"
        link.sendall(completed(102))
        printed, errors = waiting.communicate(timeout=60)
        assert waiting.returncode == 0, (printed, errors)
        outcome = json.loads(printed)
        assert outcome["body"]["name"] == "T.d.OpCodeCompleted" and outcome["stored"] is False, printed
    finally:
        link.close()
        gds.stop()


def test_a_wait_that_fails_after_the_send_says_the_command_was_sent(groundkit_bin, out):
    """The GDS takes the command and stops before the outcome. The operator is told that the command was
    sent, and does not send it again."""
    for options in (["--wait", "20"], ["--wait", "20", "--json"]):
        fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"))
        fake.late = True  # the wait reads on for the record of the send
        command = [str(groundkit_bin), "command-send", "--url", fake.url, "A.b.GO", *options]
        cli = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, cwd=out)
        try:
            wait_for("the command", lambda: fake.posts)
        finally:
            fake.stop()
            stdout, stderr = cli.communicate(timeout=60)
        assert cli.returncode == 1 and stdout == "", (stdout, stderr)
        assert "nothing was reported: A.b.GO was sent, its outcome could not be followed: " in stderr, stderr
        assert [path for path, _ in fake.posts] == ["/commands"], fake.posts


def test_a_gap_of_storage_is_said_on_an_error_output_that_is_closed(groundkit_bin, out):
    """`events 2>&1 | head` leaves an error output nobody reads: the warning of a gap is dropped there, the
    command goes on and ends as it would have (it ended with 101, a panic)."""
    gap = {"kind": "gds.storage_gap", "body": {"first_seq": "1", "last_seq": "3"}}
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary(), kinds=(*fake_gds.KINDS, "gds.storage_gap"))
    unread, closed = os.pipe()
    os.close(unread)
    events = [str(groundkit_bin), "events", "--url", fake.url]
    try:
        # Stored.
        fake.emit(gap)
        done = subprocess.run([*events, "--history", "--no-follow"], stdout=subprocess.PIPE, stderr=closed, text=True, cwd=out, timeout=60)
        assert (done.returncode, done.stdout) == (0, ""), done
        # On the stream, before the event waited for.
        cli = subprocess.Popen([*events, "--timeout", "30"], stdout=subprocess.PIPE, stderr=closed, text=True, cwd=out)
        try:
            wait_for("the stream of the command", lambda: fake.streams)
            live = json.dumps({"type": "live", "seq": "1"}).encode()
            with fake.lock:
                fake.streams[0].sendall(b"\x81" + bytes([len(live)]) + live)
            fake.emit(gap)
            fake.emit(fake_gds.event("A.b.Done", "it is done"))
            stdout, _ = cli.communicate(timeout=60)
        finally:
            cli.kill()
        assert cli.returncode == 0 and stdout.count("\n") == 1 and "it is done" in stdout, (cli.returncode, stdout)
    finally:
        os.close(closed)
        fake.stop()


def test_a_wait_that_is_refused_its_streams_sends_nothing(groundkit_bin, dictionary_kept, out):
    """Every record stream is taken: the wait is refused before the send, and no command goes to the link."""
    gds = Gds(groundkit_bin, out, dictionary=dictionary_kept)
    link = socket.create_connection(("127.0.0.1", gds.link_port))
    held = []
    try:
        wait_for("the link", lambda: gds.client.status()["link"]["state"] == "connected")
        held.extend(gds.client.stream(EVENT) for _ in range(128))
        done = gds.cli("command-send", NO_OP, "--wait", "3", check=False, timeout=30)
        assert done.returncode == 1 and "too many record streams are open" in done.stderr, done
        assert "was sent" not in done.stderr, done.stderr
        # Records are stored in their order: a send of the refused wait would be there before this one.
        gds.send(NO_OP)
        wait_for("the record of a send", lambda: gds.records(COMMAND))
        assert [r["body"]["client"] for r in gds.records(COMMAND)] == ["check"], gds.records(COMMAND)
    finally:
        for stream in held:
            stream.close()
        link.close()
        gds.stop()


def test_a_wait_reads_an_answer_numbered_before_the_send(groundkit_bin, out):
    """Flight software answers before the GDS has numbered the send, which it does after it wrote it to the
    link: the completion is the record before the one of the command, and it is the outcome of the wait."""
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"))
    fake.answer_first = fake_gds.completed(16)
    try:
        command = [str(groundkit_bin), "command-send", "--url", fake.url, "A.b.GO", "--wait", "5", "--json"]
        done = subprocess.run(command, capture_output=True, text=True, cwd=out, timeout=60)
        assert done.returncode == 0, done
        outcome = json.loads(done.stdout)
        assert outcome["body"]["name"] == "A.b.OpCodeCompleted" and outcome["seq"] == "1", done.stdout
        assert [(r["seq"], r["kind"]) for r in fake.records] == [("1", EVENT), ("2", COMMAND)], fake.records
    finally:
        fake.stop()


def test_listings_and_time_outs(gds):
    assert "CdhCore.cmdDisp.NoOpReceived" in gds.cli("events", "--list").stdout
    assert "CdhCore.cmdDisp.CommandsDispatched" in gds.cli("channels", "--list").stdout
    assert NO_OP in gds.cli("commands").stdout
    assert gds.cli("channels", "-t", "5").stdout.strip(), "a channel arrives within 5 s"
    done = gds.cli("events", "-t", "1", "--components", "no.such.component", check=False)
    assert done.returncode == 1 and done.stdout == ""


def test_a_time_out_of_zero_takes_what_is_stored_and_does_not_wait(gds):
    start = gds.client.cursor()
    gds.cli("command-send", NO_OP)
    gds.wait_for_event("OpCodeCompleted", start)
    wait_for("a sample", lambda: gds.records("fprime.channel", limit=1))
    for tool, stored in (("events", "OpCodeCompleted"), ("channels", "CdhCore.cmdDisp.CommandsDispatched")):
        # With the history, the first stored item that matches is printed, alone.
        done = gds.cli(tool, "--history", "--timeout", "0", "--search", stored, timeout=10)
        assert done.stdout.count("\n") == 1 and stored in done.stdout and done.stderr == ""
        # Without it, the item is one that comes after the tool started: a stored one is not printed, and a
        # time lets the next one come.
        command = [gds.binary, tool, "--url", gds.url, "--timeout", "60", "--search", stored]
        waiting = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, cwd=gds.out)
        wait_for("the item", lambda: gds.cli("command-send", NO_OP) and waiting.poll() is not None)
        printed, errors = waiting.communicate(timeout=60)
        assert waiting.returncode == 0 and printed.count("\n") == 1 and stored in printed, (printed, errors)
        done = gds.cli(tool, "--timeout", "0", "--search", stored, check=False, timeout=10)
        assert done.returncode in (0, 1) and done.stdout.count("\n") == 1 - done.returncode and done.stderr == ""
        done = gds.cli(tool, "--timeout", "0", "--components", "no.such.component", check=False, timeout=10)
        assert done.returncode == 1 and done.stdout == "" and done.stderr == ""
        done = gds.cli(tool, "--history", "--timeout", "0", "--components", "no.such.component", check=False, timeout=10)
        assert done.returncode == 1 and done.stdout == "" and done.stderr == ""
        done = gds.cli(tool, "--timeout=-1", check=False, timeout=10)
        assert done.returncode == 1 and done.stdout == "" and "--timeout: -1 is not between 0 and" in done.stderr


def test_file_uplink_reports_the_outcome_of_its_own_file(gds):
    """Two uplinks at once: each reports its own file, also when the one before it is canceled."""
    for name, size in (("first.bin", 3000), ("second.bin", 500)):
        with open(f"{gds.out}/{name}", "wb") as file:
            file.write(bytes(size))

    def uplink(name, destination):
        # About 3 s for the first file: the second one waits in the queue meanwhile.
        command = [gds.binary, "file-uplink", "--url", gds.url, name, destination,
                   "--file-uplink-chunk-size", "100", "--file-uplink-cooldown", "0.1"]
        return subprocess.Popen(command, stdout=subprocess.PIPE, text=True, cwd=gds.out)

    def state(destination):
        files = gds.client.get("files/uplink")["files"]
        return next((f for f in files if f["destination"] == destination), {"state": None})

    for cancel in (False, True):
        one, two = f"own-first-{cancel}.bin", f"own-second-{cancel}.bin"
        first = uplink("first.bin", one)
        wait_for("the first file being sent", lambda: state(one)["state"] == "transferring")
        second = uplink("second.bin", two)
        wait_for("the second file in the queue", lambda: state(two)["state"] == "queued")
        if cancel:
            gds.client.post(f"files/uplink/{state(one)['id']}/cancel")
        said = [process.communicate(timeout=60)[0] for process in (first, second)]
        assert second.returncode == 0, said[1]
        confirmed = [line for line in said[1].splitlines() if "Flight software confirmed receipt" in line]
        assert len(confirmed) == 1 and two in confirmed[0] and one not in said[1], said[1]
        assert state(two)["state"] == "finished"
        assert first.returncode == (1 if cancel else 0) and (cancel or one in said[0]) and two not in said[0], said[0]


def test_file_uplink_reports_what_ref_did(gds):
    with open(f"{gds.out}/up.bin", "wb") as file:
        file.write(CONTENT)
    assert "Flight software confirmed receipt" in gds.cli("file-uplink", "up.bin", "cli-up.bin").stdout
    with open(f"{gds.out}/cli-up.bin", "rb") as file:
        assert file.read() == CONTENT
    done = gds.cli("file-uplink", "up.bin", check=False)
    assert (done.returncode, done.stdout) == (2, "") and "<destination>" in done.stderr, done
    done = gds.cli("file-uplink", "up.bin", "/nonexistent-dir/sub/up.bin", check=False)
    assert done.returncode == 1 and "failed: " in done.stderr and "FileOpenError" in done.stderr
    states = {f["destination"]: (f["state"], f["reason"]) for f in gds.client.get("files/uplink")["files"]}
    assert states["cli-up.bin"] == ("finished", None)
    failed = states["/nonexistent-dir/sub/up.bin"]
    assert failed[0] == "failed" and "FileOpenError" in failed[1]
