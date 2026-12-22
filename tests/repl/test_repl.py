"""`fprime-gk repl` against Ref, typed into through a pseudo-terminal.

  the packet of a typed `CMD_NO_OP` is the packet of `fprime-gk command-send`, and Ref answers it
  the command record and the events of the command are printed, and the prompt is drawn again under them
  an event that arrives while a line is being typed is printed above that line
  a refused command puts nothing on the link and says why
  an event of Ref whose text holds escape sequences is printed as visible text
  without a terminal on the standard input, the stream is printed and nothing is read

What the terminal received is kept in `<out>/transcript.txt`.
"""
import json
import re
import signal
import subprocess

from lib import process, wire
from lib.gds import EVENT, flight
from lib.process import wait_for
from lib.terminal import Terminal, read_until, require

NO_OP = "CdhCore.cmdDisp.CMD_NO_OP"
PROMPT = "fprime-gk> "


def packets(proxy, scid):
    return [p.hex() for p in wire.uplink_packets(bytes(proxy.uplink), "ccsds", scid)]


def test_prompt_against_ref(groundkit_bin, ref_bin, dictionary, out):
    with flight(groundkit_bin, ref_bin, dictionary, out, proxied=True) as gds:
        session(gds, wire.spacecraft_id(dictionary))


def completions(gds, after):
    return [r for r in gds.records(EVENT, after_seq=after) if r["body"]["name"].endswith("OpCodeCompleted")]


def session(gds, scid):
    proxy, url = gds.proxy, gds.url

    def command_send():
        """`fprime-gk command-send` of a no-op, answered by Ref: its packet on the link."""
        before, start = len(packets(proxy, scid)), gds.client.cursor()
        gds.cli("command-send", NO_OP)
        sent = wait_for("the packet of command-send", lambda: packets(proxy, scid)[before:])
        wait_for("the command to complete", lambda: completions(gds, start))
        return sent

    # The events of this command are over before the prompt starts.
    reference = command_send()

    terminal = Terminal([gds.binary, "repl", "--url", url])
    try:
        require("the prompt is drawn", terminal.expect(re.escape(PROMPT)), terminal.seen)
        terminal.type("mute channels\r")
        require("mute channels is acknowledged", terminal.expect("muted: channels"), terminal.seen)

        # Tab completes the last part of the name to the full name of the command.
        before, at = len(packets(proxy, scid)), len(terminal.seen)
        terminal.type("cmd CMD_NO\t")
        require("Tab completes CMD_NO to the full name", terminal.expect(re.escape(f"cmd {NO_OP}"), at), terminal.seen[at:])
        terminal.type("\r")
        record = terminal.expect(rf"CMD   {re.escape(NO_OP)} \{{\}} by fprime-gk-repl-\d+: sent, opcode \d+, packet [0-9a-f]+", at)
        require("the command record is printed", record, terminal.seen[at:])
        typed = wait_for("the packet of the typed command", lambda: packets(proxy, scid)[before:])
        require(f"the typed command is on the link as command-send puts it: {reference}", typed == reference, f"{typed}")
        received = terminal.expect(r"EVENT COMMAND CdhCore\.cmdDisp\.OpCodeDispatched: [^\r\n]*", at)
        completed = terminal.expect(r"EVENT COMMAND CdhCore\.cmdDisp\.OpCodeCompleted: [^\r\n]*", at)
        no_op = terminal.expect(r"EVENT ACTIVITY_HI CdhCore\.cmdDisp\.NoOpReceived: [^\r\n]*", at)
        require("Ref answers: OpCodeDispatched, NoOpReceived and OpCodeCompleted are printed",
                received and completed and no_op, terminal.seen[at:])
        last = max(found[1] for found in (received, completed, no_op) if found)
        require("the prompt is drawn again under the events", terminal.expect(re.escape(PROMPT), last, 5.0), repr(terminal.seen[at:]))

        # An event while a line is being typed: it is printed, then the line is drawn again under it.
        at = len(terminal.seen)
        terminal.type("filt")
        require("the typed text is echoed", terminal.expect("filt", at), terminal.seen[at:])
        at = len(terminal.seen)
        also = command_send()
        other = terminal.expect(rf"CMD   {re.escape(NO_OP)} \{{\}} by [^\r\n]*: sent", at)
        event = terminal.expect(r"EVENT ACTIVITY_HI CdhCore\.cmdDisp\.NoOpReceived", at)
        require("the command of another client and its event are printed", other and event and also == reference, terminal.seen[at:])
        terminal.expect(re.escape(PROMPT + "filt"), event[1] if event else at, 5.0)
        rows = terminal.rows()
        require("above the line being typed, which is the last row and is whole",
                rows[-1] == PROMPT + "filt" and any("NoOpReceived" in row for row in rows[-4:-1]), "\n".join(rows[-6:]))
        terminal.type("ers\r")
        require("the line is still whole: `filters` answers", terminal.expect("muted: all channels", at), terminal.seen[at:])

        # A refused command: the reason of the GDS, and nothing on the link.
        before, at = len(packets(proxy, scid)), len(terminal.seen)
        terminal.type(f"cmd {NO_OP} 1\r")
        require("a refused command says why", terminal.expect(rf"not sent: {re.escape(NO_OP)} takes 0 arguments, 1 given", at), terminal.seen[at:])
        terminal.type("cmd Ref.typeDemo.CHOICE PURPLE\r")
        require("a refused value says why", terminal.expect(r"not sent: [^\r\n]*PURPLE", at), terminal.seen[at:])
        terminal.type(f"cmd {NO_OP}_STRING arg1=a arg1=b\r")
        require("a parameter named twice is refused", terminal.expect("not sent: argument arg1 is given twice", at), terminal.seen[at:])
        terminal.type("cmd Ref.nope.CMD\r")
        require("an unknown command is refused by the GDS", terminal.expect("not sent: unknown command Ref.nope.CMD", at), terminal.seen[at:])
        # A command that is sent, after them: it is the only packet since.
        marker = command_send()
        require("the refused commands put nothing on the link", packets(proxy, scid)[before:] == marker, f"{packets(proxy, scid)[before:]}")

        # A structure with members as a record prints them: the packet is the one the API encodes.
        before, at = len(packets(proxy, scid)), len(terminal.seen)
        scalars = {member: 0 for member in ("i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64")}
        scalars.update(f32="-Infinity", f64="NaN", u64="18446744073709551615")
        name = "Ref.typeDemo.SEND_SCALARS"
        encoded = gds.client.send_command(name, [scalars], dry_run=True)["packet"].hex()
        terminal.type(f"cmd {name} '{json.dumps(scalars, separators=(',', ':'))}'\r")
        require("a structure with NaN and a 64-bit integer as text is sent",
                terminal.expect(rf"CMD   {re.escape(name)} [^\r\n]*: sent", at), terminal.seen[at:])
        typed = wait_for("the packet of the structure", lambda: packets(proxy, scid)[before:])
        require(f"its packet is the one the API encodes: {encoded}", [p[-len(encoded):] for p in typed] == [encoded], f"{typed}")

        # Text from flight with escape sequences: Ref returns the argument of CMD_NO_OP_STRING in an event.
        at = len(terminal.seen)
        hostile = "A\x1b]0;TITLE\x07B\x1b[2JC"
        done = gds.cli("command-send", NO_OP + "_STRING", "--arguments", hostile, check=False)
        shown = r"A\x1b]0;TITLE\x07B\x1b[2JC"
        event = terminal.expect(rf"EVENT ACTIVITY_HI CdhCore\.cmdDisp\.NoOpStringReceived: [^\r\n]*{re.escape(shown)}", at)
        require(f"an event of Ref with ESC ] 0 ; and ESC [ 2J in its text is printed as {shown}", done.returncode == 0 and event,
                f"{done.stdout} {done.stderr} {terminal.seen[at:]!r}")
        # The record has its arguments as JSON, which writes ESC as \u001b; the backslash is doubled as any other.
        record = re.search(rf"CMD   {re.escape(NO_OP)}_STRING [^\r\n]*{re.escape(r'A\\u001b]0;TITLE\\u0007B\\u001b[2JC')}", terminal.seen[at:])
        require("the record of that command shows them as text too", record, repr(terminal.seen[at:]))
        obeyed = [bad for bad in ("\x1b]", "\x1b[2J", "\x07") if bad in terminal.seen[at:]]
        require("and none of its bytes reached the terminal as a control", not obeyed, f"{obeyed} {terminal.seen[at:]!r}")

        at = len(terminal.seen)
        terminal.type("cmds NO_OP_S\r")
        require("cmds lists the dictionary", terminal.expect(r"CdhCore\.cmdDisp\.CMD_NO_OP_STRING \(0x[0-9a-f]+\) \(arg1: string\[40\]\)", at), terminal.seen[at:])
        terminal.type("quit\r")
        try:
            code = terminal.process.wait(10)
        except subprocess.TimeoutExpired:
            code = None
        require("quit leaves with exit code 0", code == 0, f"{code}")
    finally:
        terminal.read()
        with open(f"{gds.out}/transcript.txt", "w") as file:
            file.write("\n".join(terminal.rows()) + "\n")

    # Without a terminal on the standard input: the stream is printed and nothing is read.
    # With the default action for SIGINT, whatever this check itself was started with.
    stream = subprocess.Popen([gds.binary, "repl", "--url", url], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              start_new_session=True, preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL))
    process.adopt(stream)
    printed = read_until(stream.stdout, " CHAN  ")
    command_send()
    printed += read_until(stream.stdout, rf"CMD   {re.escape(NO_OP)}(.|\n)*EVENT ACTIVITY_HI CdhCore\.cmdDisp\.NoOpReceived")
    stream.send_signal(signal.SIGINT)
    try:
        rest, errors = stream.communicate(timeout=10)
    except subprocess.TimeoutExpired:
        stream.kill()
        rest, errors = stream.communicate()
    printed += rest.decode(errors="replace")
    require("the stream is printed until interrupted: exit code 0", stream.returncode == 0, f"{stream.returncode} {errors}")
    require("with the command, its event and channel samples",
            f"CMD   {NO_OP}" in printed and "EVENT ACTIVITY_HI CdhCore.cmdDisp.NoOpReceived" in printed and " CHAN  " in printed, printed[-2000:])
    require("and no prompt", PROMPT not in printed)
