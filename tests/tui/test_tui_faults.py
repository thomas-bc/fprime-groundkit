"""`fprime-gk tui` on a pseudo-terminal against a stand-in for the GDS (`lib/fake_gds.py`): what
stock Ref and a healthy GDS do not do.

  text of flight, of the dictionary and of a refusal with escape sequences is visible text; wide characters keep the panes and the cursor in place
  colours are drawn without NO_COLOR
  one line is asked at a time: a second one is refused on the screen, which is drawn meanwhile; leaving posts nothing more
  a paste of several lines runs nothing before Enter
  without the marks of a paste a line feed is Enter, as a carriage return is; the line feed after a carriage return is not a second one
  the GDS stops and starts again with another dictionary: one line each, and that dictionary is used
  a GDS without one of the record kinds; a command the dictionary read at the start does not have is left to the GDS
  a command whose record has sequence number 0, and one whose record is not stored yet
  a GDS that answers and refuses the stream: one line
  SIGTERM, SIGHUP, SIGQUIT and SIGINT put the terminal back
  terminals of a few cells are drawn and left
"""
import os
import pty
import re
import select
import signal
import subprocess
import termios
import time

import pytest

from lib import fake_gds, process
from lib.process import free_port, wait_for
from lib.screen import Screen
from lib.terminal import require

ROWS, COLUMNS = 30, 120
HOSTILE = "a\x1b]0;TITLE\x07b\x1b[2Jc\x9b31md\r\ne\\f\u202eg"
SHOWN = "a\\x1b]0;TITLE\\x07b\\x1b[2Jc\\u{9b}31md\\r\\ne\\\\f\\u{202e}g"
LOST, BACK, OTHER = "trying again until the GDS answers", "the GDS answers again", "the GDS has another dictionary"


def start(groundkit_bin, fake, rows=ROWS, columns=COLUMNS):
    screen = Screen([groundkit_bin, "tui", "--url", fake.url], rows, columns)
    wait_for("the stream of the screen", lambda: fake.streams)
    screen.expect(lambda: "fprime-gk>" in screen.text(), 10.0)
    return screen


def ended(screen, timeout=10.0):
    try:
        code = screen.process.wait(timeout)
    except subprocess.TimeoutExpired:
        code = None
    # All that it wrote before it ended: one read takes a part of it only.
    seen = None
    while seen != len(screen.seen):
        seen = len(screen.seen)
        screen.read()
    return code


def restored(screen):
    after = termios.tcgetattr(screen.master)
    return bool(screen.modes.get(1049) is False and screen.modes.get(25) is True and screen.modes.get(2004) is False
                and after[3] & termios.ICANON and after[3] & termios.ECHO
                and after[:4] == screen.before[:4])


@pytest.mark.parametrize("path", ["/version", "/dictionary"])
def test_an_error_before_the_screen_shows_no_control(groundkit_bin, out, path):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"))
    fake.fail = {path: (500, HOSTILE)}
    master, slave = pty.openpty()
    tui = subprocess.Popen([groundkit_bin, "tui", "--url", fake.url], stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
    process.adopt(tui)
    os.close(slave)
    code, seen = tui.wait(30), b""
    while select.select([master], [], [], 0.5)[0]:
        try:
            seen += os.read(master, 65536)
        except OSError:
            break
    seen = seen.decode(errors="replace")
    obeyed = [bad for bad in ("\x1b", "\x9b", "\x07", "\u202e", "d\r\ne", "d\r\r\ne") if bad in seen]
    require(f"{path} answers 500: exit code 1, the message as `{SHOWN}`, no control written",
            code == 1 and f"error: 500 Internal Server Error: {SHOWN}" in seen and not obeyed, f"{code} {obeyed} {seen!r}")
    fake.stop()


def test_flight_text_and_wide_characters(groundkit_bin, out, monkeypatch):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO", f"A.b.{HOSTILE}"))
    monkeypatch.delenv("NO_COLOR")
    screen = start(groundkit_bin, fake)
    try:
        fake.emit(fake_gds.event(f"A.b.{HOSTILE}", HOSTILE, "WARNING_HI"))
        fake.emit(fake_gds.channel("A.x\x1b[2J", "v\x1b]0;T\x07"))
        wide = "漢字" * 60 + "🚀end"
        fake.emit(fake_gds.event("A.b.Wide", wide))
        fake.emit(fake_gds.channel("A.b.漢字", "七 units"))
        fake.emit(fake_gds.channel("A.b.Plain", "7 units"))
        shown = screen.expect(lambda: "🚀end" in screen.events() and screen.channel("A.b.Plain"))
        require("the records are on the screen", shown, screen.text())
        require(f"the event shows the text as `{SHOWN}`", f"EVENT WARNING_HI A.b.{SHOWN}: {SHOWN}" in screen.events(), screen.text())
        require("and so does the channel table", screen.channel("A.x\\x1b[2J") == "v\\x1b]0;T\\x07", screen.text())
        bad = [bad for bad in ("\x1b]", "\x9b", "\x07", "\u202e") if bad in screen.seen]
        require("nothing of it reached the terminal as a control", not bad and "TITLE" in screen.text(), f"{bad}")
        require("the event is in red, the severity of WARNING_HI", re.search(r"\x1b\[38;5;1[;m]", screen.seen), repr(re.findall(r"\x1b\[[0-9;]*m", screen.seen)))
        require("every wide character of a long event is in the pane", screen.events().count("漢") == 60 and screen.events().count("字") == 60, screen.text())
        split = screen.split()
        borders = all(row[0] == "│" and row[split] == "│" and row[COLUMNS - 1] == "│" for row in screen.cells[1:ROWS - 4])
        require("and the borders of the panes are whole in every row", borders, screen.text())
        rows = {row.split()[0]: "".join(row).index(row.split()[1]) + sum(row.count(c) for c in "漢字") for row in screen.channels() if "units" in row}
        require("the values of the channel table are in one column, after a wide name too", rows["A.b.漢字"] == rows["A.b.Plain"], f"{rows} {screen.text()}")
        screen.type("cmd 漢字🚀x")
        screen.expect(lambda: screen.command_line() == "fprime-gk> cmd 漢字🚀x")
        column = 1 + len("fprime-gk> cmd ") + 6 + 1
        require(f"the cursor is after the typed wide characters, at column {column}", (screen.row, screen.column) == (ROWS - 2, column),
                f"{screen.row} {screen.column} {screen.command_line()!r}")
        screen.type("\x1b[D\x1b[D")  # Left, twice: before the rocket
        screen.expect(lambda: screen.column == column - 3)
        require("and two columns back for a wide character", screen.column == column - 3, f"{screen.column}")
        with open(f"{out}/wide.txt", "w") as file:
            file.write(screen.text() + "\n")
        fake.emit({"kind": "fprime.command", "raw": "", "body": {"name": HOSTILE, "args": [], "client": "other", "outcome": "sent", "opcode": 1}})
        require("the command of another client shows the text so", screen.expect(lambda: f"CMD   {SHOWN} " in screen.events()), screen.text())
        screen.type("\x03cmds\r")
        require("the dictionary lists a name so", screen.expect(lambda: f"A.b.{SHOWN} (0x" in screen.events()), screen.text())
        fake.refuse = HOSTILE
        screen.type("cmd A.b.GO\r")
        require("the reason of a refusal is shown so", screen.expect(lambda: f"not sent: {SHOWN}" in screen.events()), screen.text())
        bad = [bad for bad in ("\x1b]", "\x9b", "\x07", "\u202e") if bad in screen.seen]
        require("and none of them reached the terminal as a control", not bad, f"{bad}")
        screen.type("\x03quit\r")
        require("quit leaves with exit code 0 and puts the terminal back", ended(screen) == 0 and restored(screen), f"{screen.modes}")
    finally:
        fake.stop()


def test_one_line_is_asked_at_a_time(groundkit_bin, out):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.ONE", "A.b.TWO", "A.b.THREE"))
    fake.delay = 4.0
    screen = start(groundkit_bin, fake)
    try:
        screen.type("cmd A.b.ONE\rcmd A.b.TWO\rcmd A.b.THREE\rmute channels\r")
        refusal = "not sent: the GDS has not answered `cmd A.b.ONE`; type the line again after its answer"
        refused = screen.expect(lambda: screen.events().count(refusal) == 2)
        wait_for("the first request", lambda: len(fake.posts) == 1)
        require("while the first is not answered, the next two are refused on the screen", refused and len(fake.posts) == 1, f"{fake.posts} {screen.text()}")
        require("a line that asks the GDS nothing is answered meanwhile", "muted: channels" in screen.events(), screen.text())
        require("the command pane says what is waited for", "waiting for the GDS to answer `cmd A.b.ONE`" in screen.text(), screen.text())
        screen.type("typed meanwhile")
        drawn = screen.expect(lambda: screen.command_line() == "fprime-gk> typed meanwhile", 2.0)
        require("and the screen is drawn while waiting", drawn and len(fake.posts) == 1 and "ONE {} by" not in screen.events(), screen.text())
        answered = screen.expect(lambda: "CMD   A.b.ONE {} by" in screen.events())
        require("the answer of the first is shown", answered and "waiting for the GDS" not in screen.text(), screen.text())
        screen.watch(1.0)
        require("the refused lines were not kept: one request reached the GDS", [body["name"] for _, body in fake.posts] == ["A.b.ONE"], f"{fake.posts}")
        screen.type("\x15cmd A.b.TWO\r")
        wait_for("the second request", lambda: len(fake.posts) == 2)
        screen.type("cmd A.b.THREE\r\x04")  # refused, then Ctrl-D on the empty line
        began = time.monotonic()
        code = ended(screen)
        require("leaving does not wait for the answer", code == 0 and time.monotonic() - began < 2.0, f"{code} {time.monotonic() - began}")
        require("puts the terminal back", restored(screen), f"{screen.modes}")
        said = "fprime-gk tui: left before the GDS answered `cmd A.b.TWO`: it was posted and may have been sent"
        require("and says which line was not answered", said in screen.seen.replace("\r\n", "\n"), repr(screen.seen[-600:]))
        require("nothing is posted after leaving", [body["name"] for _, body in fake.posts] == ["A.b.ONE", "A.b.TWO"], f"{fake.posts}")
    finally:
        fake.stop()


def test_a_paste_of_lines_runs_nothing(groundkit_bin, out):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.ONE", "A.b.TWO", "A.b.THREE"))
    screen = start(groundkit_bin, fake)
    try:
        # What a terminal sends for a paste: marks around it when the program asked for them (mode 2004), the bytes alone otherwise.
        marked = screen.modes.get(2004)
        pasted = "cmd A.b.ONE\rcmd\tA.b.TWO\n\x1b[2J\u202e"
        screen.type(f"\x1b[200~{pasted}\x1b[201~" if marked else pasted)
        line = screen.expect(lambda: screen.command_line() == "fprime-gk> cmd A.b.ONE cmd A.b.TWO [2J" and screen.command_line())
        require("a paste of several lines is one line: its line breaks and tabs are spaces, and only what is shown as it is enters", line, screen.text())
        # A command typed after it is the only request: nothing pasted ran.
        screen.type("\x15cmd A.b.THREE\r")
        wait_for("the request of the typed command", lambda: fake.posts)
        require("nothing pasted runs before Enter", [body["name"] for _, body in fake.posts] == ["A.b.THREE"], f"{fake.posts} {screen.text()}")
        screen.type("quit\r")
        require("quit leaves with exit code 0 and bracketed paste off", ended(screen) == 0 and restored(screen), f"{screen.modes}")
    finally:
        fake.stop()


def test_what_the_prompt_says_of_a_backslash_is_as_it_is_typed(groundkit_bin, out):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.ONE"))
    screen = start(groundkit_bin, fake)
    try:
        screen.type("help\r")
        rule = "a \\ keeps the next character and is not sent: write \\\\ for one \\, or"
        screen.expect(lambda: "Tab completes." in screen.events())
        require(f"help says the rule as `{rule}`", rule in screen.events(), screen.text())
        screen.type("mute x\\\r")
        reason = "a backslash ends the line"
        require(f"a line that ends with one is refused with `{reason}`", screen.expect(lambda: reason in screen.events()), screen.text())
        screen.type("quit\r")
        require("quit leaves with exit code 0", ended(screen) == 0 and restored(screen), f"{screen.modes}")
    finally:
        fake.stop()


def test_a_line_feed_is_enter(groundkit_bin, out):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.ONE", "A.b.TWO", "A.b.THREE"))
    screen = start(groundkit_bin, fake)
    try:
        # What a terminal without bracketed paste sends for a paste of lines: the bytes alone, here with line feeds.
        screen.type("mute channels\nunmute channels\nmute events\n")
        ran = screen.expect(lambda: "muted: events" in screen.events())
        answers = re.findall(r"(?:un)?muted: \w+", screen.events())
        require("lines pasted with line feeds run in order", ran and answers == ["muted: channels", "unmuted: channels", "muted: events"], screen.text())
        # A line that asks the GDS, then one more: as with carriage returns, the second is refused while the first waits.
        fake.delay = 2.0
        screen.type("cmd A.b.ONE\ncmd A.b.TWO\n")
        refusal = "not sent: the GDS has not answered `cmd A.b.ONE`; type the line again after its answer"
        refused = screen.expect(lambda: refusal in screen.events())
        answered = screen.expect(lambda: "CMD   A.b.ONE {} by" in screen.events())
        require("a line refused while another waits is not kept", refused and answered and [body["name"] for _, body in fake.posts] == ["A.b.ONE"], f"{fake.posts} {screen.text()}")
        fake.delay = 0.0
        # A carriage return and a line feed are one Enter: no empty line is run between the two lines.
        screen.type("unmute events\r\nmute channels\r\n")
        ran = screen.expect(lambda: "muted: channels" in screen.events().partition("unmuted: events")[2])
        after = screen.events().split("fprime-gk> unmute events")[-1]
        require("a carriage return and its line feed are one Enter", ran and after.count("fprime-gk>") == 1 and "fprime-gk> mute channels" in after, screen.text())
        # A line feed alone after typed text.
        screen.type("cmd A.b.THREE")
        typed = screen.expect(lambda: screen.command_line() == "fprime-gk> cmd A.b.THREE")
        screen.type("\n")
        wait_for("the request of the typed command", lambda: len(fake.posts) == 2)
        require("a line feed after typed text runs the line", typed and [body["name"] for _, body in fake.posts] == ["A.b.ONE", "A.b.THREE"], f"{fake.posts} {screen.text()}")
        screen.expect(lambda: "CMD   A.b.THREE {} by" in screen.events())
        screen.type("quit\n")
        require("quit and a line feed leave with exit code 0", ended(screen) == 0 and restored(screen), f"{screen.modes}")
    finally:
        fake.stop()


def test_a_gds_that_stops_and_starts_again_with_another_dictionary(groundkit_bin, out):
    port = free_port()
    fake = fake_gds.Fake(port, fake_gds.dictionary("A.b.GO"))
    screen = start(groundkit_bin, fake)
    try:
        fake.stop()
        require("the GDS stops: the events pane says so", screen.expect(lambda: LOST in screen.events()), screen.text())
        screen.type("cmd A.b.GO\r")
        require("a command says it was not sent", screen.expect(lambda: "not sent: no GDS answers at" in screen.events()), screen.text())
        screen.watch(8.0)
        require("eight seconds without a GDS add no line", screen.events().count(LOST) == 1 and BACK not in screen.events(), screen.text())
        fake = fake_gds.Fake(port, fake_gds.dictionary("A.b.GO", "Other.x.NEW"))  # the same version string
        back = screen.expect(lambda: BACK in screen.events() and OTHER in screen.events(), 40.0)
        require("the GDS starts again with another dictionary: one line for each",
                back and screen.events().count(BACK) == 1 and screen.events().count(OTHER) == 1 and screen.events().count(LOST) == 1, screen.text())
        fake.emit(fake_gds.channel("A.b.Count", "7"))
        require("its channel samples fill the table", screen.expect(lambda: screen.channel("A.b.Count") == "7"), screen.text())
        screen.type("cmd NE\t")
        require("Tab completes from the new dictionary", screen.expect(lambda: screen.command_line() == "fprime-gk> cmd Other.x.NEW"), screen.text())
        screen.type("\r")
        sent = screen.expect(lambda: "CMD   Other.x.NEW {} by" in screen.events())
        require("and a command reaches the new GDS", sent and fake.posts == [("/commands", {"name": "Other.x.NEW", "args": []})], f"{fake.posts} {screen.text()}")
        with open(f"{out}/restart.txt", "w") as file:
            file.write(screen.text() + "\n")
        screen.type("quit\r")
        require("quit leaves with exit code 0", ended(screen) == 0)
    finally:
        fake.stop()


def test_a_gds_without_a_record_kind_and_a_command_the_dictionary_does_not_have(groundkit_bin, out):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"), kinds=("fprime.event", "fprime.command"))
    screen = start(groundkit_bin, fake)
    try:
        missing = "the GDS has no records of kind fprime.channel: none are shown"
        fake.emit(fake_gds.event("A.b.Seen", "an event"))
        shown = screen.expect(lambda: "A.b.Seen: an event" in screen.events())
        require("without the channel records, one line says so and events are shown", shown and screen.events().count(missing) == 1, screen.text())
        screen.type("cmd Other.x.NEW 1\r")
        sent = screen.expect(lambda: 'CMD   Other.x.NEW {"arg1":"1"} by' in screen.events())
        require("a command the dictionary read here does not have is left to the GDS, which accepts it",
                sent and fake.posts == [("/commands", {"name": "Other.x.NEW", "args": ["1"]})], f"{fake.posts} {screen.text()}")
        fake.refuse = "unknown command Other.x.NEW"
        screen.type("cmd Other.x.NEW\r")
        refused = screen.expect(lambda: "not sent: unknown command Other.x.NEW" in screen.events())
        require("and its refusal is the reason of the GDS", refused, screen.text())
        screen.type("quit\r")
        require("quit leaves with exit code 0", ended(screen) == 0)
    finally:
        fake.stop()


def test_a_command_whose_record_has_sequence_number_0_and_one_whose_record_is_not_stored_yet(groundkit_bin, out):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"), first_seq=0)
    screen = start(groundkit_bin, fake)
    try:
        screen.type("cmd A.b.GO\r")
        answered = screen.expect(lambda: "CMD   A.b.GO {} by" in screen.events())
        require("a command whose record has sequence number 0 is answered with its record",
                answered and [r["seq"] for r in fake.records] == ["0"], f"{fake.records} {screen.text()}")
        fake.late = True
        screen.type("cmd A.b.GO\r")
        said = screen.expect(lambda: "sent; its record is not stored yet" in screen.events())
        require("a command whose record is not stored yet is said sent, with no record shown", said and screen.events().count("CMD   ") == 1, screen.text())
        screen.type("quit\r")
        require("quit leaves with exit code 0", ended(screen) == 0)
    finally:
        fake.stop()


def test_a_gds_that_refuses_the_stream(groundkit_bin, out):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"))
    fake.no_stream = True
    screen = Screen([groundkit_bin, "tui", "--url", fake.url], ROWS, COLUMNS)
    try:
        lost = screen.expect(lambda: "no stream here; " + LOST in screen.events())
        wait_for("the screen to ask for the stream three more times", lambda: screen.read() or fake.stream_refusals >= 4, 60)
        require("one line says so, and more refusals add none", lost and screen.events().count(LOST) == 1, screen.text())
        screen.type("cmd A.b.GO\r")
        require("a command still goes through", screen.expect(lambda: "CMD   A.b.GO {} by" in screen.events()), screen.text())
        fake.no_stream = False
        back = screen.expect(lambda: BACK in screen.events(), 40.0)
        require("the stream is there again: one line", back and screen.events().count(BACK) == 1, screen.text())
        screen.type("quit\r")
        require("quit leaves with exit code 0", ended(screen) == 0)
    finally:
        fake.stop()


def test_signals_and_terminals_of_a_few_cells(groundkit_bin, out):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"))
    try:
        for number in (signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT, signal.SIGINT, signal.SIGALRM, signal.SIGUSR1, signal.SIGUSR2):
            screen = start(groundkit_bin, fake)
            screen.type("half a li")
            screen.expect(lambda: screen.command_line() == "fprime-gk> half a li")
            before = termios.tcgetattr(screen.master)
            require(f"{number.name}: the screen is the alternate one and the terminal is raw", screen.modes.get(1049) and not before[3] & termios.ICANON)
            screen.process.send_signal(number)
            code = ended(screen)
            require(f"{number.name}: fprime-gk tui ends with exit code {128 + number}", code == 128 + number, f"{code}")
            require(f"{number.name}: on the main screen, cursor shown, line mode with echo, as it was", restored(screen), f"{screen.modes}")

        # Terminals of a few cells.
        for rows, columns in ((1, 1), (2, 5), (4, 12), (8, 30)):
            screen = start(groundkit_bin, fake, rows=rows, columns=columns)
            fake.emit(fake_gds.event("A.b.Wide", "漢字" * 20))
            fake.emit(fake_gds.channel("A.b.Count", "7"))
            screen.type("cmd GO\t\thelp 漢字漢字漢字漢字漢字漢字漢字\r\x1b[5~\x1b[6~\x1b[1;3A")
            screen.watch(1.0)
            alive = screen.process.poll() is None
            screen.type("\x03quit\r")
            code = ended(screen)
            require(f"{rows} by {columns}: drawn, typed into, and left with exit code 0 and the terminal put back", alive and code == 0 and restored(screen),
                    f"{alive} {code} {screen.seen[-2000:]!r}")
    finally:
        fake.stop()

