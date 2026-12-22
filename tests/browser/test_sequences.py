"""The Sequences tab against Ref: the editor, its errors, Build, and a sequence uplinked and run."""
import os
import re
import struct
import subprocess

from playwright.sync_api import expect

from lib.gds import EVENT
from lib.process import wait_for
from pages import NO_OP, NO_OP_STRING, show

TEXT = "; two commands\nR00:00:00 CdhCore.cmdDisp.CMD_NO_OP\nR00:00:01 CdhCore.cmdDisp.CMD_NO_OP_STRING \"from a sequence\"\n"


def editor(page, name=None):
    """The tab, and what reads and writes the text of its editor. With `name`: the file name, for the flight
    directory `.` (Ref runs in a directory of this check, and a command takes 40 characters)."""
    show(page, "sequences")
    tab = page.locator("groundkit-sequences")
    if name:
        tab.locator("#sequence-name").fill(name)
        tab.locator("#sequence-directory").fill(".")
    written = lambda: page.evaluate('() => document.querySelector("#sequence-editor .CodeMirror").CodeMirror.getValue()')  # noqa: E731
    write = lambda value: page.evaluate(  # noqa: E731
        '(value) => document.querySelector("#sequence-editor .CodeMirror").CodeMirror.setValue(value)', value)
    return tab, written, write


def test_a_sequence_needs_a_file_name_and_known_commands(page, gds):
    tab, written, write = editor(page)
    assert written() == "" and not tab.locator("#sequence-run").is_enabled()
    assert not tab.locator("#sequence-binary").is_enabled()
    staged = gds.client.get("files/uplink")["directory"]
    expect(tab.locator("#sequence-name-error")).to_have_text("Supply filename ending with .seq")
    tab.locator("#sequence-uplink").click()
    # As the Python page: the answer to the request takes the place of the message of the field.
    expect(tab.locator("#sequence-name-error")).to_have_text("Supply filename with .seq suffix")
    tab.locator("#sequence-name").fill("page.seq")
    # A directory of the flight side; `Ref` runs in a directory of this check, and a command takes 40 characters.
    tab.locator("#sequence-directory").fill(".")
    write("R00:00:00 Not.a.COMMAND\n")
    tab.locator("#sequence-uplink").click()
    wrong = f"{staged}/page.seq:1: 'Not.a.COMMAND' does not match any command in the command dictionary."
    expect(tab.locator("#sequence-result")).to_have_value(wrong)


def test_errors_are_listed_and_marked_as_the_text_is_written_and_nothing_is_built(page, gds):
    """A wrong number of arguments is refused as by `fprime-gk seqgen` and `command-send`, with the line and the
    command; nothing is built or uplinked."""
    tab, written, write = editor(page, "page.seq")
    staged = gds.client.get("files/uplink")["directory"]
    uplinks = len(gds.client.get("files/uplink")["files"])
    write("R00:00:00 CdhCore.cmdDisp.CMD_NO_OP\nR00:00:01 CdhCore.cmdDisp.CMD_TEST_CMD_1\n"
          "  R00:00:02 CdhCore.cmdDisp.CMD_NO_OP 1, 2\n")
    # As it is written: every error with its line and column, listed under the editor and marked in it.
    # Read in one step: the list is drawn again as the text is checked.
    where = lambda: [tuple(cells) for cells in page.eval_on_selector_all(  # noqa: E731
        "#sequence-problems tbody tr", "(rows) => rows.map((row) => [row.cells[0].innerText, row.cells[1].innerText])")]
    wait_for("the errors of the text", lambda: len(where()) == 2)
    assert where() == [("2:1", "CdhCore.cmdDisp.CMD_TEST_CMD_1 takes 3 arguments, 0 given"),
                       ("3:3", "CdhCore.cmdDisp.CMD_NO_OP takes 0 arguments, 2 given")], where()
    expect(tab.locator(".CodeMirror-lint-marker-error")).to_have_count(2)
    expect(tab.locator(".CodeMirror-lint-mark-error").nth(1)).to_be_attached()
    tab.locator("#sequence-problems td.where").nth(1).click()
    assert page.evaluate('() => { const c = document.querySelector("#sequence-editor .CodeMirror").CodeMirror.getCursor(); '
                         'return [c.line, c.ch]; }') == [2, 2]
    # A text that cannot be read has the one error, at the character.
    write("R00:00:00 CdhCore.cmdDisp.CMD_NO_OP\nR00:00:03 ?\n")
    wait_for("the syntax error", lambda: where() == [("2:11", "syntax error: unexpected '?'")])
    write("R00:00:00 CdhCore.cmdDisp.CMD_NO_OP\nR00:00:01 CdhCore.cmdDisp.CMD_TEST_CMD_1\n"
          "R00:00:02 CdhCore.cmdDisp.CMD_NO_OP 1, 2\n")
    # Build: the errors of the compiler, nothing to save or to uplink.
    tab.locator("#sequence-build").click()
    expect(tab.locator("#sequence-result")).to_have_value(re.compile("CMD_TEST_CMD_1 takes 3 arguments, 0 given"))
    assert not tab.locator("#sequence-binary").is_enabled()
    tab.locator("#sequence-uplink").click()
    expect(tab.locator("#sequence-result")).to_have_value(
        f"{staged}/page.seq:2: CdhCore.cmdDisp.CMD_TEST_CMD_1 takes 3 arguments, 0 given\n"
        f"{staged}/page.seq:3: CdhCore.cmdDisp.CMD_NO_OP takes 0 arguments, 2 given")
    assert len(gds.client.get("files/uplink")["files"]) == uplinks


def test_a_sequence_is_opened_saved_built_uplinked_and_run(page, gds, groundkit_bin, dictionary):
    tab, written, write = editor(page)
    uplinks = len(gds.client.get("files/uplink")["files"])
    tab.locator("#sequence-directory").fill(".")
    with page.expect_file_chooser() as chooser:
        tab.locator("#sequence-open").click()
    chooser.value.set_files({"name": "opened.seq", "mimeType": "text/plain", "buffer": TEXT.encode()})
    expect(tab.locator("#sequence-name")).to_have_value("opened.seq")
    assert written() == TEXT
    tab.locator("#sequence-name").fill("page.seq")
    with page.expect_download() as download:
        tab.locator("#sequence-save").click()
    assert download.value.suggested_filename == "page.seq" and open(download.value.path()).read() == TEXT
    expect(tab.locator("#sequence-problems")).to_have_text("No problems found in the sequence.")
    # Build alone: the binary is made and can be saved; nothing is uplinked.
    tab.locator("#sequence-build").click()
    expect(tab.locator("#sequence-result")).to_have_value(re.compile(r"^Sequence is \d+ bytes with timebase ANY\nCRC: \d+ \(0x[0-9A-F]+\)\n$"))
    with page.expect_download() as download:
        tab.locator("#sequence-binary").click()
    saved = open(download.value.path(), "rb").read()
    assert download.value.suggested_filename == "page.bin" and len(gds.client.get("files/uplink")["files"]) == uplinks
    assert not tab.locator("#sequence-run").is_enabled()
    tab.locator("#sequence-uplink").click()
    expect(tab.locator("#sequence-result")).to_have_value(re.compile("Please confirm"))
    said = tab.locator("#sequence-result").input_value()
    with open(f"{gds.out}/page.seq", "w") as file:
        file.write(TEXT)
    subprocess.run([groundkit_bin, "seqgen", "--dictionary", dictionary, f"{gds.out}/page.seq", f"{gds.out}/page.tool.bin"],
                   check=True, capture_output=True)
    built = open(f"{gds.out}/page.tool.bin", "rb").read()
    wait_for("the sequence on the Ref side",
                      lambda: os.path.exists(f"{gds.ref_dir}/page.bin") and os.path.getsize(f"{gds.ref_dir}/page.bin") == len(built))
    assert open(f"{gds.ref_dir}/page.bin", "rb").read() == built and saved == built
    wait_for("the uplink finished", lambda: [t for t in gds.client.get("files/uplink")["files"]
                                                     if t["name"] == "page.bin" and t["state"] == "finished"])
    # The events to confirm before Run are shown in place.
    expect(tab.locator("#sequence-events li").filter(has_text="Received file ./page.bin")).to_have_count(1)
    crc = struct.unpack(">I", built[-4:])[0]
    assert said == (f"Sequence is {len(built) - 15} bytes with timebase ANY\nCRC: {crc} (0x{crc:04X})\n"
                    "Uplinking to ./page.bin. Please confirm uplink EVRs before running.\n"), said
    before = gds.client.cursor()
    tab.locator("#sequence-run").click()
    expect(tab.locator("#sequence-result")).to_have_value("Sent CS_RUN for ./page.bin")
    wait_for("the sequence ran", lambda: [e for e in gds.records(EVENT, after_seq=before)
                                                   if e["body"]["name"] == "Ref.cmdSeq.CS_SequenceComplete"])
    ran = [e["body"]["name"].rsplit(".", 1)[1] for e in gds.records(EVENT, after_seq=before)]
    assert "NoOpStringReceived" in ran, ran


def test_command_names_and_enumeration_constants_complete_while_writing(page, gds):
    tab, written, write = editor(page)
    tab.locator("#sequence-editor .CodeMirror").click()
    page.keyboard.type("R00:00:00 cmdDisp.CMD_NO")
    hints = page.locator(".CodeMirror-hints li")
    expect(hints).to_have_text([NO_OP, NO_OP_STRING])
    page.keyboard.press("ArrowDown")
    page.keyboard.press("Enter")
    assert written() == f"R00:00:00 {NO_OP_STRING}"
    page.keyboard.type(" ")
    expect(tab.locator("#sequence-signature")).to_contain_text("arg1")
    page.keyboard.type('"x"\nR00:00:01 Ref.typeDemo.CHOICE ')
    page.keyboard.press("Control+Space")
    expect(hints).to_have_text(["ONE", "TWO", "RED", "BLUE"])
    page.keyboard.type("R")
    expect(hints).to_have_text(["RED"])
    page.keyboard.press("Enter")
    assert written() == f'R00:00:00 {NO_OP_STRING} "x"\nR00:00:01 Ref.typeDemo.CHOICE RED'
    expect(tab.locator("#sequence-problems")).to_have_text("No problems found in the sequence.")


def test_esc_then_tab_leaves_the_editor_which_tab_alone_never_does(page, gds):
    """Tab indents in the editor: with the keyboard alone there was no way out of it (WCAG 2.1.2)."""
    tab, written, write = editor(page)
    write("")
    inside = "() => !!document.activeElement.closest('#sequence-editor')"
    tab.locator("#sequence-editor .CodeMirror").click()
    page.keyboard.press("Tab")
    assert page.evaluate(inside) and written().strip(" \t") == "" and written() != ""
    expect(tab.locator("#sequence-keys")).to_have_text("Tab indents; Esc then Tab leaves the editor")
    # Esc, then something written: Tab indents again.
    page.keyboard.press("Escape")
    page.keyboard.type("x")
    page.keyboard.press("Tab")
    assert page.evaluate(inside)
    page.keyboard.press("Escape")
    page.keyboard.press("Tab")
    assert not page.evaluate(inside) and page.evaluate("() => document.activeElement !== document.body")
    after = page.evaluate("() => document.activeElement.id || document.activeElement.textContent.trim()")
    text = written()
    # Back in it with Shift+Tab, and out the other way: to the control before it.
    page.keyboard.press("Shift+Tab")
    assert page.evaluate(inside)
    page.keyboard.press("Escape")
    page.keyboard.press("Shift+Tab")
    assert not page.evaluate(inside) and page.evaluate("() => document.activeElement !== document.body")
    assert page.evaluate("() => document.activeElement.id || document.activeElement.textContent.trim()") != after
    assert written() == text


def test_enter_after_a_name_typed_in_full_starts_a_new_line(page, gds):
    """The completion list is still open after the last letter of a name: Enter there ends the line."""
    tab, written, write = editor(page)
    tab.locator("#sequence-editor .CodeMirror").click()
    hints = page.locator(".CodeMirror-hints li")
    page.keyboard.type(f"R00:00:00 {NO_OP}")
    expect(hints).to_have_text([NO_OP, NO_OP_STRING])
    page.keyboard.press("Enter")
    expect(hints).to_have_count(0)
    page.keyboard.type("R00:00:01 Ref.typeDemo.CHOICE RED")
    expect(hints).to_have_text(["RED"])
    page.keyboard.press("Enter")
    page.keyboard.type(f"R00:00:01 {NO_OP}")
    assert written() == f"R00:00:00 {NO_OP}\nR00:00:01 Ref.typeDemo.CHOICE RED\nR00:00:01 {NO_OP}"
    expect(tab.locator("#sequence-problems")).to_have_text("No problems found in the sequence.")
