"""`fprime-gk tui` against Ref, typed into through a pseudo-terminal and read as a screen.

  the packet of a typed `CMD_NO_OP` is the packet of `fprime-gk command-send`, and Ref answers it
  the command record and the events of the command are in the events pane
  the channel table holds the latest value of a channel: it changes with the next command
  a refused command puts nothing on the link and says why
  quit puts the terminal back: main screen, cursor shown, line mode and echo

The screen after the commands is kept in `<out>/screen.txt`.
"""
import json
import re
import subprocess
import termios

from lib import wire
from lib.gds import EVENT, flight
from lib.process import wait_for
from lib.screen import Screen
from lib.terminal import require

NO_OP = "CdhCore.cmdDisp.CMD_NO_OP"
COUNT = "CdhCore.cmdDisp.CommandsDispatched"
ROWS, COLUMNS = 45, 180
OFFERS = "┌ Tab ─"  # the top of the list of what Tab offers


def packets(proxy, scid):
    return [p.hex() for p in wire.uplink_packets(bytes(proxy.uplink), "ccsds", scid)]


def test_screen_against_ref(groundkit_bin, ref_bin, dictionary, out):
    with flight(groundkit_bin, ref_bin, dictionary, out, proxied=True) as gds:
        session(gds, dictionary)


def session(gds, dictionary):
    proxy, url, scid = gds.proxy, gds.url, wire.spacecraft_id(dictionary)
    with open(dictionary) as file:
        last = max(command["name"] for command in json.load(file)["commands"])

    # `fprime-gk command-send` of a no-op; its events are over before the screen starts.
    before, start = len(packets(proxy, scid)), gds.client.cursor()
    gds.cli("command-send", NO_OP)
    reference = wait_for("the packet of command-send", lambda: packets(proxy, scid)[before:])
    wait_for("the command to complete", lambda: [
        r for r in gds.records(EVENT, after_seq=start) if r["body"]["name"].endswith("OpCodeCompleted")])

    screen = Screen([gds.binary, "tui", "--url", url], ROWS, COLUMNS)
    try:
        titles = screen.expect(lambda: all(title in screen.text() for title in (" Events and commands ", " Channels: ", "fprime-gk> ")))
        require("the three panes are drawn on the alternate screen", titles and screen.modes.get(1049), screen.text())
        sample = screen.expect(lambda: screen.channel("Ref.systemResources.MEMORY_USED"))
        require(f"the channel table fills from the stream: Ref.systemResources.MEMORY_USED is {sample} KB", sample, screen.text())

        # Tab completes the last part of the name as far as the two commands that have it share.
        before = len(packets(proxy, scid))
        screen.type("cmd CMD_NO\t")
        completed = screen.expect(lambda: screen.command_line() == f"fprime-gk> cmd {NO_OP}")
        require("Tab completes CMD_NO to the name the offers share", completed, screen.text())
        require("and lists the offers over the panes", f"│{NO_OP}_STRING" in screen.text() and OFFERS in screen.text(), screen.text())
        screen.type("\r")
        record = rf"CMD   {re.escape(NO_OP)} \{{\}} by fprime-gk-tui-\d+: sent, opcode \d+, packet ([0-9a-f]+)"
        shown = screen.expect(lambda: re.search(record, screen.events()))
        require("the command record is in the events pane", shown, screen.text())
        typed = wait_for("the packet of the typed command", lambda: packets(proxy, scid)[before:])
        require(f"the typed command is on the link as command-send puts it: {reference}", typed == reference, f"{typed}")
        require("the record shows that packet", shown and [shown.group(1)] == reference, f"{shown and shown.group(1)}")
        events = ("EVENT COMMAND CdhCore.cmdDisp.OpCodeDispatched: Opcode 0x", "EVENT ACTIVITY_HI CdhCore.cmdDisp.NoOpReceived: Received a NO-OP command",
                  "EVENT COMMAND CdhCore.cmdDisp.OpCodeCompleted: Opcode 0x")
        answered = screen.expect(lambda: all(event in screen.events() for event in events))
        require("Ref answers: OpCodeDispatched, NoOpReceived and OpCodeCompleted are in the events pane", answered, screen.text())
        require("the offers are gone and the command line is empty", OFFERS not in screen.text() and screen.command_line() == "fprime-gk>", screen.text())

        # The counter is telemetry, a second behind the commands: the first value may not count the command above yet.
        first = screen.expect(lambda: screen.channel(COUNT))
        require(f"the channel table shows {COUNT}: {first}", first and first.isdigit(), screen.text())
        screen.type(f"cmd {NO_OP}\r")
        second = screen.expect(lambda: screen.channel(COUNT) not in (None, first) and screen.channel(COUNT))
        require(f"and its value after one more command, in the same row: {second}", first and second and int(second) > int(first),
                f"{first} {second}\n{screen.text()}")
        screen.expect(lambda: screen.events().count(events[2]) == 2)
        require("no channel sample is in the events pane", " CHAN " not in screen.events(), screen.text())
        with open(f"{gds.out}/screen.txt", "w") as file:
            file.write(screen.text() + "\n")

        # A command that is refused.
        before = len(packets(proxy, scid))
        screen.type(f"cmd {NO_OP} 1\r")
        refused = f"not sent: {NO_OP} takes 0 arguments, 1 given"
        require("a refused command says why", screen.expect(lambda: refused in screen.events()), screen.text())
        require("and how the command is typed", screen.expect(lambda: f"usage: cmd {NO_OP}" in screen.events()), screen.text())
        screen.type("cmd Ref.typeDemo.CHOICE PURPLE\r")
        value = 'not sent: argument choice: "PURPLE" is not a constant of enum Ref.Choice'
        require("a refused value says why", screen.expect(lambda: value in screen.events()), screen.text())
        screen.type(f"cmd {NO_OP}_STRING arg1=a arg1=b\r")
        twice = "not sent: argument arg1 is given twice"
        require("a parameter named twice is refused", screen.expect(lambda: twice in screen.events()), screen.text())
        # A command that is sent, after them: it is the only packet since.
        screen.type(f"cmd {NO_OP}\r")
        screen.expect(lambda: screen.events().count(events[2]) == 3)
        require("the refused commands put nothing on the link", packets(proxy, scid)[before:] == reference, f"{packets(proxy, scid)[before:]}")

        # A structure typed as the records print it: the packet is the one the API encodes.
        scalars = {member: 0 for member in ("i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64")}
        scalars.update(f32="-Infinity", f64="NaN", u64="18446744073709551615")
        encoded = gds.client.send_command("Ref.typeDemo.SEND_SCALARS", [scalars], dry_run=True)["packet"].hex()
        before = len(packets(proxy, scid))
        screen.type(f"cmd Ref.typeDemo.SEND_SCALARS '{json.dumps(scalars, separators=(',', ':'))}'\r")
        typed = wait_for("the packet of the structure", lambda: packets(proxy, scid)[before:])
        require(f"a structure with NaN and a 64-bit integer as text is on the link: {encoded}", [p[-len(encoded):] for p in typed] == [encoded], f"{typed}")

        # Scrollback and filters.
        screen.type("cmds\r")
        listed = screen.expect(lambda: f"{last} (0x" in screen.events())
        require(f"cmds lists the dictionary in the events pane, to its last command {last}", listed, screen.text())
        screen.type("\x1b[5~" * 60)  # Page Up, past the start
        back = screen.expect(lambda: "lines back" in screen.rows()[0] and f"fprime-gk tui on {url}" in screen.events())
        require("Page Up goes back to the first line", back, screen.text())
        require("where the record of the first command is", re.search(record, screen.events()), screen.text())
        screen.type("\x1b[6~" * 60)  # Page Down
        follows = screen.expect(lambda: "lines back" not in screen.rows()[0] and f"{last} (0x" in screen.events())
        require("Page Down follows the stream again", follows, screen.text())
        # Of CdhCore alone: Ref.wasmSeq has a channel of that name too, sampled now and then.
        screen.type("subscribe CdhCore.*.CommandsDispatched\r")
        only = screen.expect(lambda: " Channels: 1 of " in screen.rows()[0] and [row.split()[0] for row in screen.channels() if row] == [COUNT])
        require("a subscription leaves its channels in the table", only, screen.text())

        screen.type("quit\r")
        try:
            code = screen.process.wait(10)
        except subprocess.TimeoutExpired:
            code = None
        screen.read()
        require("quit leaves with exit code 0", code == 0, f"{code}")
        require("on the main screen, with the cursor shown", screen.modes.get(1049) is False and screen.modes.get(25) is True, f"{screen.modes}")
        after = termios.tcgetattr(screen.master)
        line_mode = after[3] & termios.ICANON and after[3] & termios.ECHO
        require("and the terminal in line mode with echo, as it was", line_mode and after[:4] == screen.before[:4], f"{screen.before} {after}")
    finally:
        screen.read()
        with open(f"{gds.out}/terminal.raw", "w") as file:
            file.write(screen.seen)

    # Without a terminal.
    piped = subprocess.run([gds.binary, "tui", "--url", url], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
    require("fprime-gk tui stops", piped.returncode != 0 and "needs a terminal" in piped.stderr and not piped.stdout,
            f"{piped.returncode} {piped.stdout} {piped.stderr}")

