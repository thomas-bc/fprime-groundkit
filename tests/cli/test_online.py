"""The subcommands of `fprime-gk` that talk to a running GDS, against Ref: what they print, where, and how they end."""
import json

import pytest

from lib.gds import COMMAND, EVENT, flight
from lib.process import wait_for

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
    assert done.returncode == 1 and done.stdout == "" and "was sent, the flight software said nothing of it" in done.stderr
    gds.wait_for_event("OpCodeCompleted", start)
    # Nothing is sent to wait for.
    for other in ("--dry-run", "--list"):
        assert gds.cli("command-send", NO_OP, "--wait", other, check=False).returncode == 2


def test_listings_and_time_outs(gds):
    assert "CdhCore.cmdDisp.NoOpReceived" in gds.cli("events", "--list").stdout
    assert "CdhCore.cmdDisp.CommandsDispatched" in gds.cli("channels", "--list").stdout
    assert NO_OP in gds.cli("commands").stdout
    assert gds.cli("channels", "-t", "5").stdout.strip(), "a channel arrives within 5 s"
    done = gds.cli("events", "-t", "1", "--components", "no.such.component", check=False)
    assert done.returncode == 1 and done.stdout == ""


def test_file_uplink_reports_what_ref_did(gds):
    with open(f"{gds.out}/up.bin", "wb") as file:
        file.write(CONTENT)
    assert "Flight software confirmed receipt" in gds.cli("file-uplink", "up.bin", "cli-up.bin").stdout
    with open(f"{gds.out}/cli-up.bin", "rb") as file:
        assert file.read() == CONTENT
    done = gds.cli("file-uplink", "up.bin", check=False)
    assert done.returncode == 1 and "no destination on the spacecraft" in done.stdout
    done = gds.cli("file-uplink", "up.bin", "/nonexistent-dir/sub/up.bin", check=False)
    assert done.returncode == 1 and "failed: " in done.stdout and "FileOpenError" in done.stdout
    states = {f["destination"]: (f["state"], f["reason"]) for f in gds.client.get("files/uplink")["files"]}
    assert states["cli-up.bin"] == ("finished", None)
    failed = states["/nonexistent-dir/sub/up.bin"]
    assert failed[0] == "failed" and "FileOpenError" in failed[1]
