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
    # The answer was about the name: it is not left under the toolbar once a name is written.
    expect(tab.locator("#sequence-name-error")).to_have_count(0)
    expect(tab.locator("#sequence-error")).to_have_text("")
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
    # As every command of the page, with the deadline of the wait of the page.
    with page.expect_request(lambda request: request.method == "POST" and "/api/v1/commands" in request.url) as sent:
        tab.locator("#sequence-run").click()
    assert sent.value.url.endswith("/api/v1/commands?deadline=5")
    expect(tab.locator("#sequence-result")).to_have_value("Sent CS_RUN for ./page.bin")
    wait_for("the sequence ran", lambda: [e for e in gds.records(EVENT, after_seq=before)
                                                   if e["body"]["name"] == "Ref.cmdSeq.CS_SequenceComplete"])
    ran = [e["body"]["name"].rsplit(".", 1)[1] for e in gds.records(EVENT, after_seq=before)]
    assert "NoOpStringReceived" in ran, ran


def test_the_problems_listed_are_those_of_the_last_text_whatever_order_the_answers_come_in(page, gds):
    """Two checks under way: the answer for the older text comes last, and is not the one listed."""
    tab, written, write = editor(page)
    held = []
    answered = []

    def check(route):
        if "Not.a.COMMAND" in (route.request.post_data or "") and not answered:
            held.append(route)  # the check of the first text waits for the one of the second
        else:
            route.continue_()
    page.route("**/api/v1/sequences/check", check)
    asks = lambda text: lambda request: request.url.endswith("/sequences/check") and text in request.post_data  # noqa: E731
    with page.expect_request(asks("Not.a.COMMAND")):
        write("R00:00:00 Not.a.COMMAND\n")
    # The route is given to `check` by a call of the page.
    wait_for("the check of the first text to be held", lambda: page.evaluate("1") and held)
    with page.expect_response(lambda response: asks(NO_OP)(response.request)):
        write(f"R00:00:00 {NO_OP}\n")
    expect(tab.locator("#sequence-problems")).to_have_text("No problems found in the sequence.")
    answered.append(True)
    with page.expect_response(lambda response: asks("Not.a.COMMAND")(response.request)) as late:
        held[0].continue_()
    assert late.value.finished() is None
    # A request of the page made after the late answer: once it is answered, the page has read the late one.
    page.evaluate('() => document.querySelector("groundkit-sequences").gk.api.post("/sequences/check", { text: "" })')
    expect(tab.locator("#sequence-problems")).to_have_text("No problems found in the sequence.")
    assert tab.locator(".CodeMirror-lint-marker-error").count() == 0


def test_a_build_that_fails_uplinks_nothing_though_the_same_text_was_built_before(page, gds):
    tab, written, write = editor(page, "again.seq")
    write(TEXT)
    built = re.compile(r"^Sequence is \d+ bytes")
    tab.locator("#sequence-build").click()
    expect(tab.locator("#sequence-result")).to_have_value(built)
    uplinks = len(gds.client.get("files/uplink")["files"])
    refused = '{"error":{"code":"invalid","message":"try later"}}'
    page.route("**/api/v1/sequences/compile", lambda route: route.fulfill(status=422, content_type="application/json", body=refused))
    tab.locator("#sequence-uplink").click()
    expect(tab.locator("#sequence-result")).to_have_value(re.compile("try later"))
    # Build answers once Uplink is over: what Uplink queued, if anything, is in the list by then.
    page.unroute("**/api/v1/sequences/compile")
    tab.locator("#sequence-build").click()
    expect(tab.locator("#sequence-result")).to_have_value(built)
    assert len(gds.client.get("files/uplink")["files"]) == uplinks
    assert not tab.locator("#sequence-run").is_enabled()


def test_a_text_changed_during_a_build_leaves_no_binary_to_save(page, gds):
    """Save Binary gave the binary of the text sent, not of the text shown: the answer came after the change."""
    tab, written, write = editor(page, "changed.seq")
    write(f"R00:00:00 {NO_OP}\n")
    held = []
    page.route("**/api/v1/sequences/compile", held.append)
    with page.expect_request("**/api/v1/sequences/compile"):
        tab.locator("#sequence-build").click()
    write(f"R00:00:00 {NO_OP}\nR00:00:01 {NO_OP}\n")
    held[0].continue_()
    expect(tab.locator("#sequence-result")).to_have_value(re.compile(r"^Sequence is \d+ bytes"))
    assert not tab.locator("#sequence-binary").is_enabled()
    first = tab.locator("#sequence-result").input_value()
    # A build of the text shown gives its binary.
    page.unroute("**/api/v1/sequences/compile")
    tab.locator("#sequence-build").click()
    expect(tab.locator("#sequence-result")).not_to_have_value(first)
    expect(tab.locator("#sequence-binary")).to_be_enabled()
    with page.expect_download() as saved:
        tab.locator("#sequence-binary").click()
    with open(saved.value.path(), "rb") as binary:
        assert binary.read().hex() == gds.client.post("sequences/compile", {"name": "changed.seq", "text": written()})["hex"]


def test_an_uplink_that_is_refused_keeps_the_events_of_the_sequence_uplinked_before(page, gds):
    tab, written, write = editor(page, "kept.seq")
    write(TEXT)
    tab.locator("#sequence-uplink").click()
    received = tab.locator("#sequence-events li").filter(has_text="Received file ./kept.bin")
    expect(received).to_have_count(1)
    refused = '{"error":{"code":"invalid","message":"try later"}}'

    def upload(route):
        if route.request.method == "POST":
            route.fulfill(status=422, content_type="application/json", body=refused)
        else:
            route.continue_()
    page.route("**/api/v1/files/uplink?*", upload)
    tab.locator("#sequence-uplink").click()
    expect(tab.locator("#sequence-result")).to_have_value("try later")
    # Run still names the first file: the events that confirm it stay under its heading.
    expect(tab.locator("h3").filter(has_text="Events that name ./kept.bin")).to_have_count(1)
    expect(received).to_have_count(1)
    assert tab.locator("#sequence-run").is_enabled()


def test_an_uplink_into_a_paused_queue_says_that_the_file_waits(page, gds):
    """It said `Uplinking to ...` whatever the queue did, and nothing came for as long as it was paused."""
    tab, written, write = editor(page, "waits.seq")
    write(TEXT)
    gds.client.post("files/uplink/pause")
    try:
        tab.locator("#sequence-uplink").click()
        expect(tab.locator("#sequence-result")).to_have_value(re.compile(
            r"Queued for \./waits\.bin, not sent: the uplink queue is paused: resume it in Uplink \(Unpause\)\."))
        assert "Uplinking to" not in tab.locator("#sequence-result").input_value()
        assert [f["state"] for f in gds.client.get("files/uplink")["files"] if f["name"] == "waits.bin"] == ["queued"]
    finally:
        gds.client.post("files/uplink/resume")
    expect(tab.locator("#sequence-events li").filter(has_text="Received file ./waits.bin")).to_have_count(1)
    # A queue that runs is said as before.
    tab.locator("#sequence-uplink").click()
    expect(tab.locator("#sequence-result")).to_have_value(re.compile(r"Uplinking to \./waits\.bin\."))


def test_run_waits_for_a_file_the_flight_software_took(page, gds):
    """An uplink to a directory that does not exist left Run enabled, for a file that is not there."""
    tab, written, write = editor(page, "absent.seq")
    tab.locator("#sequence-directory").fill("no-such-directory")
    write(TEXT)
    tab.locator("#sequence-uplink").click()
    events = tab.locator("#sequence-events li")
    expect(events.filter(has_text="Could not open file no-such-directory/absent.bin")).to_have_count(1, timeout=30000)
    expect(tab.locator("#sequence-run")).to_be_disabled()
    # The events of the refusal stay under their heading, and a file that is received can be run.
    expect(tab.locator("h3").filter(has_text="Events that name no-such-directory/absent.bin")).to_have_count(1)
    # What to change is said where the refusal is: the directory, and the one a `Ref` on a workstation takes.
    expect(tab.locator("#sequence-run")).to_have_attribute("title", re.compile("cannot write to Uplink Directory"))
    expect(tab.locator("#sequence-directory")).to_have_attribute("title", re.compile(r"; \. for a Ref run"))
    tab.locator("#sequence-directory").fill(".")
    tab.locator("#sequence-uplink").click()
    expect(events.filter(has_text="Received file ./absent.bin")).to_have_count(1, timeout=30000)
    expect(tab.locator("#sequence-run")).to_be_enabled()


def test_an_uplink_without_the_link_names_the_link_before_the_queue(page, gds):
    """With the link disabled it said that the queue is paused and to resume it, which the GDS refuses
    for as long as the link is not connected."""
    tab, written, write = editor(page, "nolink.seq")
    write(TEXT)
    gds.client.post("link", {"enabled": False})
    try:
        wait_for("the link disabled", lambda: gds.client.status()["link"]["state"] == "disabled")
        tab.locator("#sequence-uplink").click()
        expect(tab.locator("#sequence-result")).to_have_value(re.compile(r"Queued for \./nolink\.bin, not sent: the link is disabled"))
        said = tab.locator("#sequence-result").input_value()
        assert "not sent: the uplink queue is paused" not in said and "Uplinking to" not in said, said
        # A queue that the drop of the link paused is named after the link, with when it can be resumed.
        if gds.client.get("files/uplink")["paused"]:
            assert "and the uplink queue is paused: resume it in Uplink (Unpause) once the link is connected." in said, said
    finally:
        gds.client.post("link", {"enabled": True})
        wait_for("the link", lambda: gds.client.status()["link"]["state"] == "connected")
        gds.client.post("files/uplink/resume")
    expect(tab.locator("#sequence-events li").filter(has_text="Received file ./nolink.bin")).to_have_count(1, timeout=30000)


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


def test_the_editor_keeps_its_line_numbers_narrow_when_its_style_sheet_comes_after_it(page, gds):
    """A page loaded on the tab makes the editor before its style sheet is applied (Firefox, each time): the
    column of line numbers was measured as wide as the editor, and the text written was out of view."""
    held = []
    page.route("**/codemirror/codemirror.css", held.append)
    page.goto(gds.url + "#Sequences")
    page.reload()
    page.wait_for_selector("#sequence-editor .CodeMirror")
    wait_for("the request of the style sheet of the editor", lambda: held)
    # What makes the editor measure its gutter again, as leaving it does.
    page.evaluate('() => document.querySelector("#sequence-editor .CodeMirror").CodeMirror.setOption("lineNumbers", true)')
    for route in held:
        route.continue_()
    page.unroute("**/codemirror/codemirror.css")
    width = '() => document.querySelector("#sequence-editor .CodeMirror-linenumbers").getBoundingClientRect().width'
    wait_for("a column of line numbers of a few characters", lambda: 0 < page.evaluate(width) < 100, timeout=10.0)
    page.evaluate('() => document.querySelector("#sequence-editor .CodeMirror").CodeMirror.setValue("R00:00:00 A.B\\n")')
    expect(page.locator("#sequence-editor .CodeMirror-line").first).to_be_in_viewport()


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
