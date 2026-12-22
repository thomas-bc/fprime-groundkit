"""`fprime-gk repl` on a pseudo-terminal against a stand-in for the GDS (`lib/fake_gds.py`): what stock Ref
and a healthy GDS do not do.

  text of flight with escape sequences reaches the terminal as visible text, with colour and without, and when piped
  a GDS without one of the record kinds, and one whose first sequence number is 0
  a command the dictionary read at the start does not have is left to the GDS
  the GDS stops: one line, then silence; it starts again with another dictionary under the same version: one line, and that dictionary is used
  an error before the prompt, and the line being typed or pasted, show no control either
  a paste is read key by key and runs nothing; an answer 503 is printed as a refusal
  what is typed while a command is sent is not echoed by the terminal
  a GDS that answers and refuses the stream: one line
  SIGTERM, SIGHUP, SIGQUIT, SIGINT, SIGALRM, SIGUSR1 and SIGUSR2 put the terminal back and keep the history
"""
import os
import re
import signal
import subprocess
import termios

from lib import fake_gds, process
from lib.process import free_port, wait_for
from lib.terminal import Terminal, read_until, require

PROMPT = "fprime-gk> "
# A window title, a cleared screen, a C1 control, a line break, a backslash, a reversal of direction.
# and one of each other class of the rule: NUL, backspace, DEL, a C1 line break, a tab, a mark without width, an isolate, a BOM.
HOSTILE = "a\x1b]0;TITLE\x07b\x1b[2Jc\x9b31md\r\ne\\f\u202eg\x00\x08\x7f\x85\t\u200b\u2066\ufeffh"
SHOWN = "a\\x1b]0;TITLE\\x07b\\x1b[2Jc\\u{9b}31md\\r\\ne\\\\f\\u{202e}g\\x00\\x08\\x7f\\u{85}\\t\\u{200b}\\u{2066}\\u{feff}h"
LOST, BACK, OTHER = "trying again until the GDS answers", "the GDS answers again", "the GDS has another dictionary"


def obeyed(seen):
    """What of HOSTILE a terminal would obey, in what was written to it."""
    return [bad for bad in ("\x1b]", "\x1b[2J", "\x9b", "\x07", "\u202e", "d\r\ne", "d\r\r\ne", "\x00", "\x08", "\x7f", "\x85", "\t", "\u200b", "\u2066", "\ufeff") if bad in seen]


def prompt(groundkit_bin, fake):
    opened = fake.opened  # not `streams`: the one of a prompt that just left may still be listed
    terminal = Terminal([groundkit_bin, "repl", "--url", fake.url])
    require("the prompt is drawn", terminal.expect(re.escape(PROMPT)), terminal.seen)
    wait_for("the stream of the prompt", lambda: fake.opened > opened)
    return terminal


def test_flight_text_with_escape_sequences_is_shown_as_visible_text(groundkit_bin, out, monkeypatch):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO", f"A.b.{HOSTILE}"))
    for name, colour in (("without colour", False), ("with colour", True)):
        with monkeypatch.context() as changed:
            if colour:
                changed.delenv("NO_COLOR")
            terminal = prompt(groundkit_bin, fake)
        at = len(terminal.seen)
        fake.emit(fake_gds.event(f"A.b.{HOSTILE}", HOSTILE, "WARNING_HI"))
        fake.emit(fake_gds.channel(f"A.b.{HOSTILE}", HOSTILE))
        fake.emit({"kind": "fprime.command", "raw": "", "body": {"name": HOSTILE, "args": [HOSTILE], "client": HOSTILE,
                                                             "outcome": "refused", "reason": HOSTILE, "opcode": 1}})
        fake.emit(fake_gds.event("A.b.Last", "the last one"))
        require(f"{name}: the records are printed", terminal.expect("the last one", at), terminal.seen[at:])
        seen = terminal.seen[at:]
        require(f"{name}: event, channel and command show the text as `{SHOWN}`",
                f"EVENT WARNING_HI A.b.{SHOWN}: {SHOWN}" in re.sub(r"\x1b\[\d+m", "", seen) and f"CHAN  A.b.{SHOWN} = {SHOWN}" in seen
                and f"CMD   {SHOWN} " in seen, repr(seen))
        at = len(terminal.seen)
        terminal.type("cmds\r")
        require(f"{name}: the dictionary lists a name as visible text", terminal.expect(re.escape(f"A.b.{SHOWN} (0x"), at), repr(terminal.seen[at:]))
        fake.refuse = HOSTILE
        terminal.type("cmd A.b.GO\r")
        require(f"{name}: the reason of a refusal is visible text", terminal.expect(re.escape(f"not sent: {SHOWN}"), at), repr(terminal.seen[at:]))
        fake.refuse = None
        terminal.type("quit\r")
        require(f"{name}: quit leaves with exit code 0", terminal.ended() == 0)
        terminal.read()
        require(f"{name}: nothing of it reached the terminal as a control", not obeyed(terminal.seen), f"{obeyed(terminal.seen)} {terminal.seen!r}")
        coloured = "\x1b[31mWARNING_HI\x1b[0m" in terminal.seen
        require(f"{name}: the severity is {'in red' if colour else 'plain'}", coloured == colour, repr(terminal.seen))

    piped = subprocess.Popen([groundkit_bin, "repl", "--url", fake.url], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                             start_new_session=True, preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL))
    process.adopt(piped)
    wait_for("the stream of the piped prompt", lambda: fake.opened == 3)
    fake.emit(fake_gds.event(f"A.b.{HOSTILE}", HOSTILE))
    fake.emit(fake_gds.channel(f"A.b.{HOSTILE}", HOSTILE))
    printed = read_until(piped.stdout, r"CHAN [^\n]*\n")
    piped.send_signal(signal.SIGINT)
    printed += piped.communicate(timeout=10)[0].decode()
    require("piped: the same visible text, one record a line",
            f"EVENT ACTIVITY_HI A.b.{SHOWN}: {SHOWN}\n" in printed and f"CHAN  A.b.{SHOWN} = {SHOWN}\n" in printed and printed.count("\n") == 2
            and not obeyed(printed), repr(printed))
    fake.stop()


def test_an_error_before_the_prompt_shows_no_control(groundkit_bin, out):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"))
    for path in ("/version", "/dictionary"):
        fake.fail = {path: (500, HOSTILE)}
        terminal = Terminal([groundkit_bin, "repl", "--url", fake.url])
        code = terminal.ended()
        terminal.read()
        require(f"{path} answers 500: the prompt ends with exit code 1 and the message as `{SHOWN}`",
                code == 1 and f"error: 500 Internal Server Error: {SHOWN}" in terminal.seen and not obeyed(terminal.seen), f"{code} {terminal.seen!r}")
    piped = subprocess.run([groundkit_bin, "repl", "--url", fake.url], stdin=subprocess.DEVNULL, capture_output=True, timeout=30)
    printed = piped.stderr.decode(errors="replace")
    require("piped: the same", piped.returncode == 1 and f"error: 500 Internal Server Error: {SHOWN}" in printed and not obeyed(printed), repr(printed))
    fake.stop()
    terminal = Terminal([groundkit_bin, "repl", "--url", f"http://127.0.0.1:1/{HOSTILE}".replace("\x00", "")])  # an argument cannot hold NUL
    code = terminal.ended()
    terminal.read()
    require("no GDS at `--url`: the address is in the error as visible text",
            code == 1 and "error: no GDS answers at http://127.0.0.1:1/a\\x1b]0;TITLE" in terminal.seen and not obeyed(terminal.seen), f"{code} {terminal.seen!r}")


def test_what_is_typed_or_pasted(groundkit_bin, out):
    history = f"{out}/.fprime_gk_history"
    with open(history, "w") as file:  # as `c381880f` could leave it
        file.write("#V2\ncmds plain\ncmds \x07\u202e\n")
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"), first_seq=0)
    terminal = prompt(groundkit_bin, fake)
    at = len(terminal.seen)
    terminal.type("cmd A.b.GO\r")
    answered = terminal.expect(r"CMD   A\.b\.GO \{\} by fprime-gk-repl-\d+: sent", at)
    require("a command whose record has sequence number 0 is answered", answered and [r["seq"] for r in fake.records] == ["0"],
            f"{fake.records} {terminal.seen[at:]!r}")
    at = len(terminal.seen)
    # Pasted: U+202E, a C1 control and marks without width between letters; then a quoted insert of BEL.
    terminal.type("cmd A.b.GO x\u202e\u009b\u200b\ufeffZ")
    terminal.type(b"\x16\x07\x11\x07")
    terminal.type("\r")
    sent = terminal.expect(r"CMD   A\.b\.GO \{\"arg1\":\"xZ\"\} by fprime-gk-repl-\d+: sent", at)
    require("characters that would not be shown as they are do not enter the line: the argument sent is what the row shows",
            sent and fake.posts[-1] == ("/commands", {"name": "A.b.GO", "args": ["xZ"]}) and "cmd A.b.GO xZ" in terminal.rows()[-5:-1].__str__(),
            f"{fake.posts} {terminal.seen[at:]!r}")
    at = len(terminal.seen)
    # A paste as the terminal marks it, and one that holds the marks itself: read key by key all the same.
    for number, (begin, end) in enumerate((("\x1b[200~", "\x1b[201~"), ("\x1b[200~\x1b[200~", "\x1b[201~"))):
        terminal.type(f"cmd A.b.GO {begin}p\u202eq\u009b31mr\x07\x1b]0;PWN\x07\x1b[2Js{end}\r")
        sent = terminal.expect(r"CMD   A\.b\.GO \{\"arg1\":\"[^\r\n]*\"\} by fprime-gk-repl-\d+: sent", at)
        argument = fake.posts[-1][1]["args"] if sent else None
        require(f"a marked paste ({number}) leaves in the line only what is shown as it is: {argument}",
                sent and all(c.isascii() and c.isprintable() for c in argument[0]) and argument[0].startswith("pq") and argument[0].endswith("s"),
                f"{fake.posts[-1]} {terminal.seen[at:]!r}")
        at = len(terminal.seen)
    posts = len(fake.posts)
    terminal.type("\x1b[200~cmds GO\r\ncmd A.b.GO one\ncmd A.b.GO\ttwo\x1b[201~")
    terminal.expect("two", at)  # the last word: the row is drawn again at each line break of the paste
    require("a paste of several lines runs nothing: its line breaks and tabs are spaces in the line",
            len(fake.posts) == posts and "cmds GO  cmd A.b.GO one cmd A.b.GO two" in terminal.rows()[-1], f"{fake.posts[posts:]} {terminal.rows()[-3:]}")
    terminal.type("\x15")
    terminal.watch(0.2)
    terminal.type("\x1b[200~cmds G")  # a paste whose end never comes
    terminal.watch(1.0)  # longer than the prompt waits for the end of a paste
    terminal.type("O\r")
    require("a paste without its end mark is over after a moment: Enter is Enter again", terminal.expect(r"A\.b\.GO \(0x", at), repr(terminal.seen[at:]))
    at = len(terminal.seen)
    fake.refuse, fake.refuse_status = "link down", 503
    terminal.type("cmd A.b.GO\r")
    require("an answer 503 of the GDS is printed as its refusal", terminal.expect("refused: 503 Service Unavailable: link down", at)
            and "may have been sent" not in terminal.seen[at:], repr(terminal.seen[at:]))
    fake.refuse, fake.refuse_status = None, 400
    at = len(terminal.seen)
    terminal.type(b"cmds \x9b")  # one byte that is not UTF-8
    dropped = terminal.expect("line dropped: ", at)
    terminal.type("cmds GO\r")
    require("a byte that is not text drops the line, and the prompt goes on", dropped and terminal.expect(r"A\.b\.GO \(0x", at), repr(terminal.seen[at:]))
    at = len(terminal.seen)
    terminal.type("\x1b[A" * 12)
    terminal.expect("cmds plain", at)
    terminal.type("\x15quit\r")
    require("quit leaves with exit code 0", terminal.ended() == 0)
    terminal.read()
    require("the lines of the history were recalled, the one with controls was not", "cmds plain" in terminal.seen[at:], repr(terminal.seen[at:]))
    require("nothing reached the terminal as a control", not obeyed(terminal.seen), f"{obeyed(terminal.seen)} {terminal.seen!r}")
    kept = open(history).read()
    require("and the history holds the line as sent", "cmd A.b.GO xZ\n" in kept and not obeyed(kept.replace("\x07\u202e", "", 1)), repr(kept))
    fake.stop()


def test_what_is_pasted_while_a_command_is_sent(groundkit_bin, out):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"))
    terminal = prompt(groundkit_bin, fake)
    fake.delay = 1.0  # of the link: the prompt is not reading keys meanwhile
    at = len(terminal.seen)
    terminal.type("cmd A.b.GO\r")
    wait_for("the command at the GDS", lambda: fake.posts)
    terminal.type("cmd A.b.GO p\u202e\u009bq\r")
    sent = terminal.expect(r"CMD   A\.b\.GO \{\"arg1\":\"pq\"\} by fprime-gk-repl-\d+: sent", at)
    require("what is typed while a command is sent is the next line", sent, f"{fake.posts} {terminal.seen[at:]!r}")
    require("and the terminal did not echo its controls", not obeyed(terminal.seen[at:]), f"{obeyed(terminal.seen[at:])} {terminal.seen[at:]!r}")
    terminal.type("quit\r")
    require("quit leaves with exit code 0", terminal.ended() == 0)
    require("and the terminal echoes again", termios.tcgetattr(terminal.master)[3] & termios.ECHO)
    fake.stop()


def test_a_gds_that_refuses_the_stream(groundkit_bin, out):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"))
    fake.no_stream = True
    terminal = Terminal([groundkit_bin, "repl", "--url", fake.url])
    lost = terminal.expect(LOST)
    wait_for("the prompt to ask for the stream three more times", lambda: terminal.read() or fake.stream_refusals >= 4, 60)
    require("one line says so, and more refusals add none", lost and terminal.seen.count(LOST) == 1 and "no stream here; " + LOST in terminal.seen, terminal.seen)
    at = len(terminal.seen)
    terminal.type("cmd A.b.GO\r")
    require("a command still goes through", terminal.expect(r"CMD   A\.b\.GO \{\} by fprime-gk-repl-\d+: sent", at), terminal.seen[at:])
    fake.no_stream = False
    require("the stream is there again: one line", terminal.expect(BACK, at, 40.0) and terminal.seen.count(BACK) == 1, terminal.seen[at:])
    terminal.type("quit\r")
    require("quit leaves with exit code 0", terminal.ended() == 0)
    fake.stop()


def test_a_gds_that_stops_and_starts_again_with_another_dictionary(groundkit_bin, out):
    port = free_port()
    fake = fake_gds.Fake(port, fake_gds.dictionary("A.b.GO"), kinds=("fprime.event", "fprime.command"))
    terminal = prompt(groundkit_bin, fake)
    try:
        missing = terminal.expect("the GDS has no records of kind fprime.channel: none are shown")
        fake.emit(fake_gds.event("A.b.Seen", "an event"))
        require("without the channel records, one line says so and events are printed", missing and terminal.expect("A.b.Seen: an event"), terminal.seen)

        at = len(terminal.seen)
        terminal.type("cmd Other.x.NEW 1\r")
        sent = terminal.expect(r"CMD   Other\.x\.NEW \{\"arg1\":\"1\"\} by fprime-gk-repl-\d+: sent", at)
        require("a command the dictionary read here does not have is left to the GDS, which accepts it",
                sent and fake.posts == [("/commands", {"name": "Other.x.NEW", "args": ["1"]})], f"{fake.posts} {terminal.seen[at:]}")
        fake.refuse = "unknown command Other.x.NEW"
        terminal.type("cmd Other.x.NEW\r")
        require("and its refusal is the reason of the GDS", terminal.expect("not sent: unknown command Other.x.NEW", at), terminal.seen[at:])

        at = len(terminal.seen)
        fake.stop()
        lost = terminal.expect(LOST, at)
        terminal.type("cmd A.b.GO\r")
        refused = terminal.expect(r"not sent: no GDS answers at [^\r\n]*", at)
        require("the GDS stops: one line says so, and a command says it was not sent", lost and refused, terminal.seen[at:])
        terminal.watch(8.0)
        notes = [line for line in terminal.seen[at:].split("\n") if LOST in line or BACK in line]
        require("eight seconds without a GDS add no line", len(notes) == 1, f"{notes}")

        at = len(terminal.seen)
        fake = fake_gds.Fake(port, fake_gds.dictionary("A.b.GO", "Other.x.NEW"))  # the same version string
        back = terminal.expect(BACK, at, 40.0)
        require("the GDS starts again: one line says so", back and terminal.seen[at:].count(BACK) == 1 and LOST not in terminal.seen[at:], terminal.seen[at:])
        require("and one that it has another dictionary", terminal.expect(OTHER, at) and terminal.seen[at:].count(OTHER) == 1, terminal.seen[at:])
        fake.emit(fake_gds.event("A.b.Again", "after the restart"))
        require("its events are printed", terminal.expect("A.b.Again: after the restart", at), terminal.seen[at:])
        at = len(terminal.seen)
        terminal.type("cmds NEW\r")
        require("cmds lists the new dictionary", terminal.expect(r"Other\.x\.NEW \(0x", at), terminal.seen[at:])
        at = len(terminal.seen)
        terminal.type("cmd NE\t")
        require("Tab completes from it", terminal.expect(r"cmd Other\.x\.NEW", at), terminal.seen[at:])
        terminal.type("\r")
        require("and a command reaches the new GDS", terminal.expect(r"CMD   Other\.x\.NEW \{\} by fprime-gk-repl-\d+: sent", at)
                and fake.posts == [("/commands", {"name": "Other.x.NEW", "args": []})], f"{fake.posts} {terminal.seen[at:]}")
        terminal.type("quit\r")
        require("quit leaves with exit code 0", terminal.ended() == 0)
    finally:
        terminal.read()
        with open(f"{out}/restart.txt", "w") as file:
            file.write("\n".join(terminal.rows()) + "\n")
        fake.stop()


def test_signals_put_the_terminal_back_and_keep_the_history(groundkit_bin, out):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"))
    history = f"{out}/.fprime_gk_history"
    for number in (signal.SIGTERM, signal.SIGHUP, signal.SIGQUIT, signal.SIGINT, signal.SIGALRM, signal.SIGUSR1, signal.SIGUSR2):
        if os.path.exists(history):
            os.remove(history)
        terminal = prompt(groundkit_bin, fake)
        at = len(terminal.seen)
        terminal.type(f"cmds {number.name}\r")
        terminal.expect(re.escape(PROMPT), terminal.expect(f"cmds {number.name}", at)[1])  # the line is entered
        terminal.type("half a li")
        terminal.expect("half a li", at)
        require(f"{number.name}: the terminal is raw while the prompt reads", not terminal.line_mode())
        terminal.process.send_signal(number)
        code = terminal.ended()
        require(f"{number.name}: the prompt ends with exit code {128 + number}", code == 128 + number, f"{code}")
        require(f"{number.name}: the terminal is in line mode with echo, as it was", terminal.line_mode())
        terminal.read()
        require(f"{number.name}: bracketed paste is not left on", re.findall(r"\x1b\[\?2004[hl]", terminal.seen)[-1:] == ["\x1b[?2004l"],
                repr(terminal.seen[-80:]))
        kept = os.path.exists(history) and open(history).read()
        require(f"{number.name}: the history has the line entered before", kept and f"cmds {number.name}" in kept, f"{kept!r}")
    fake.stop()



def test_a_command_whose_record_is_not_stored_yet(groundkit_bin, out):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"))
    fake.late = True
    terminal = prompt(groundkit_bin, fake)
    at = len(terminal.seen)
    terminal.type("cmd A.b.GO\r")
    said = terminal.expect(r"sent; its record is not stored yet", at)
    require("the prompt says the command is sent, and prints no record it does not have", said and "CMD" not in terminal.seen[at:], repr(terminal.seen[at:]))
    terminal.type("quit\r")
    require("quit leaves with exit code 0", terminal.ended() == 0)
    fake.stop()
