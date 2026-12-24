"""The Commanding tab against Ref: the form and its typed inputs, the Command String, the history, the command list."""
import base64
import re
import struct

import pytest
from fprime_groundkit import ApiError
from playwright.sync_api import expect

from lib.gds import COMMAND
from lib.process import wait_for
from pages import HTML, NO_OP, NO_OP_STRING, TEST_CMD, choose, dispatched_since, events_named, flown, rows, run, settled, show


def stored(page, gds):
    """The record of the command the page says it sent, once stored: the last one stored may be of a command before."""
    expect(page.locator("#command-message")).to_contain_text("sent (record")
    seq = re.search(r"sent \(record (\d+)\)", page.text_content("#command-message")).group(1)
    return wait_for("the command", lambda: next((r for r in gds.records(COMMAND) if r["seq"] == seq), None), 10)


def typed(page, gds, values):
    """Type each text into its input, send, and return what the inputs show and the packet sent (None when refused)."""
    for key, text in values.items():
        page.fill(f'[data-arg="{key}"]', "")
        page.locator(f'[data-arg="{key}"]').press_sequentially(text)
    shown = {key: page.input_value(f'[data-arg="{key}"]') for key in values}
    page.click("#command-send")
    expect(page.locator("#command-message")).to_be_visible()
    if "error-text" in (page.get_attribute("#command-message", "class") or ""):
        return shown, None
    return shown, base64.b64decode(stored(page, gds)["raw"])


def listed(page):
    """Wait for the history row of the command the page says it sent, and return its sequence number.

    The row comes after the answer: a click on a row found before it lands on the row above once the list moves.
    """
    seq = re.search(r"sent \(record (\d+)\)", page.text_content("#command-message")).group(1)
    page.wait_for_selector(f'#command-history tbody tr[data-row="{seq}"]')
    return seq


def send_test_command(page):
    """`CMD_TEST_CMD_1, 5, 1.5, 7` written in the Command String and sent: a history row and a filled form."""
    page.fill("#command-string", f"{TEST_CMD}, 5, 1.5, 7")
    page.press("#command-string", "Tab")
    expect(page.locator("#command-select")).to_have_value(TEST_CMD)
    page.click("#command-send")
    expect(page.locator("#command-message")).to_contain_text("CMD_TEST_CMD_1 sent")
    listed(page)


def test_a_wrong_value_is_refused_in_the_page_or_by_the_gds(page, gds):
    choose(page, TEST_CMD)
    page.fill("[data-arg=arg1]", "not a number")
    page.fill("[data-arg=arg2]", "2.5")
    page.fill("[data-arg=arg3]", "300")
    sent = len(flown(gds))
    page.click("#command-send")
    expect(page.locator("#command-message.error-text")).to_contain_text("CMD_TEST_CMD_1 was not sent: argument arg1")
    assert len(flown(gds)) == sent, "an invalid command was sent"
    # The GDS checks the values: the page shows its answer, and marks an input left empty.
    cases = [("arg1", "-5", None), ("arg1", "0", None), ("arg1", "", "an argument has no value"),
             ("arg1", "2147483648", "out of range for I32"), ("arg1", "abc", "not an integer"),
             ("arg3", "0b101", None), ("arg3", "0o17", None), ("arg3", "0x10", None), ("arg3", "255", None),
             ("arg3", "256", "out of range for U8"), ("arg3", "-1", "out of range for U8")]
    assert page.get_attribute("[data-arg=arg2]", "type") == "number", "a float is a number input"
    for name, text, message in cases:
        for key, good in (("arg1", "1"), ("arg2", "-2.5"), ("arg3", "1")):
            page.fill(f"[data-arg={key}]", text if key == name else good)
        sent = len(flown(gds))
        page.click("#command-send")
        if message is None:
            expect(page.locator("#command-message")).to_contain_text("CMD_TEST_CMD_1 sent")
            wait_for(f"the record of {name}={text!r}", lambda: len(flown(gds)) == sent + 1, 10)
        else:
            expect(page.locator("#command-message.error-text")).to_contain_text(message)
            assert ("invalid" in page.get_attribute(f"[data-arg={name}]", "class")) == (text == ""), (name, text)
            assert len(flown(gds)) == sent, f"{name}={text!r} was sent"


def test_numbers_typed_key_by_key_are_sent_with_the_bytes_of_the_value(page, gds):
    """Every form of number the Python GDS page takes; what is compared is the packet sent."""
    choose(page, TEST_CMD)
    floats = [("1e3", 1000.0), ("1E3", 1000.0), ("-2.5e-3", -0.0025), ("1e-2", 0.01), (".5", 0.5), ("-.5", -0.5),
              ("-0", -0.0), ("3.25", 3.25), ("-17", -17.0), ("1.5e+2", 150.0)]
    for text, value in floats:
        shown, raw = typed(page, gds, {"arg1": "1", "arg2": text, "arg3": "5"})
        assert shown["arg2"] == text, f"{text!r} typed, the field shows {shown['arg2']!r}"
        assert raw is not None and raw.endswith(struct.pack(">ifB", 1, value, 5)), (text, raw and raw.hex())
    integers = [("arg3", "0b101", 5), ("arg3", "0B11", 3), ("arg3", "0o17", 15), ("arg3", "0O7", 7), ("arg3", "0x10", 16),
                ("arg3", "0XfF", 255), ("arg3", "200", 200), ("arg1", "-2147483648", -2147483648), ("arg1", "17", 17)]
    for name, text, value in integers:
        shown, raw = typed(page, gds, {"arg1": "1", "arg2": "2", "arg3": "5", name: text})
        expected = {"arg1": 1, "arg3": 5, name: value}
        assert raw is not None and raw.endswith(struct.pack(">ifB", expected["arg1"], 2.0, expected["arg3"])), \
            (name, text, raw and raw.hex())
    # A text that is not a number, in a float field: the field stays empty and nothing is sent.
    for text in ("abc", "e", "1e", "--1", "-Infinity", "1e400", "NaN", "-inf"):
        # A valid command first: the message of the text before is gone.
        assert typed(page, gds, {"arg1": "1", "arg2": "2", "arg3": "5"})[1] is not None
        shown, raw = typed(page, gds, {"arg1": "1", "arg2": text, "arg3": "5"})
        assert raw is None, f"{text!r} was sent as {raw.hex()}"
    choose(page, "Ref.typeDemo.SEND_SCALARS")
    members = {"i8": "-8", "i16": "-16", "i32": "-32", "i64": "-64", "u8": "0x8", "u16": "0b10000", "u32": "0o40",
               "u64": "64", "f32": "2.5e1", "f64": "-2.5e-3"}
    shown, raw = typed(page, gds, {f"scalar_input.{name}": text for name, text in members.items()})
    assert raw is not None and raw.endswith(struct.pack(">bhiqBHIQfd", -8, -16, -32, -64, 8, 16, 32, 64, 25.0, -0.0025)), \
        raw and raw.hex()
    # A member out of range: its own message, and the sentence the Python page writes under the struct.
    shown, raw = typed(page, gds, {f"scalar_input.{name}": text for name, text in {**members, "u64": "18446744073709551616"}.items()})
    assert raw is None, raw and raw.hex()
    assert "u64" in page.text_content("#command-message"), page.text_content("#command-message")
    shown, raw = typed(page, gds, {"scalar_input.u64": "64", "scalar_input.i8": "200", "scalar_input.f32": "x"})
    assert raw is None, raw and raw.hex()


def test_a_command_string_for_the_command_shown_fills_the_form_it_is_sent_from(page, gds):
    """With no message under the form, the inputs stayed empty and Send Command sent the values of the line."""
    choose(page, TEST_CMD)
    for line in (f"{TEST_CMD}, 41, 4.5, 42", f"{TEST_CMD}, 43, 5.5, 44"):
        page.fill("#command-string", line)
        page.press("#command-string", "Enter")
        for name, text in zip(("arg1", "arg2", "arg3"), line.split(", ")[1:]):
            expect(page.locator(f'[data-arg="{name}"]')).to_have_value(text)
        expect(page.locator("#command-string")).to_have_value(line)
        page.click("#command-clear")
        expect(page.locator('[data-arg="arg1"]')).to_have_value("")


def test_the_command_string_shows_the_numbers_that_are_stored(page, gds):
    """`0x10` and `1_000` are numbers for the GDS: the line showed `0` and `1` while 16 and 1000 were sent."""
    send_test_command(page)
    for arg1, arg3, sent in (("0x10", "1_00", (16, 100)), ("1_000", "0X10", (1000, 16)), ("-0b101", "+0o17", (-5, 15))):
        line = f"{TEST_CMD}, {arg1}, 2.5, {arg3}"
        shown, raw = typed(page, gds, {"arg1": arg1, "arg2": "2.5", "arg3": arg3})
        assert page.input_value("#command-string") == line
        assert raw is not None and raw.endswith(struct.pack(">ifB", sent[0], 2.5, sent[1])), raw and raw.hex()
        # The same line typed and entered: it fills the form and stays as typed.
        page.click("#command-clear")
        page.fill("#command-string", line)
        page.press("#command-string", "Enter")
        expect(page.locator('[data-arg="arg1"]')).to_have_value(arg1)
        expect(page.locator('[data-arg="arg3"]')).to_have_value(arg3)
        expect(page.locator("#command-string")).to_have_value(line)
        page.click("#command-send")
        assert base64.b64decode(stored(page, gds)["raw"]).endswith(struct.pack(">ifB", sent[0], 2.5, sent[1]))


def test_a_boolean_nobody_touched_is_not_sent_and_an_array_keeps_its_elements(page, gds):
    # The frames the Python GDS page sent to Ref for the same steps; the command packet is inside.
    untouched = "20440425001000c0000018000005002003000000000000000a6e6f66696c652e62696efff9be"
    kept = "2044041a001000c020000d00001000500300000000000000017513"
    choose(page, "FileHandling.fileManager.RemoveFile")
    assert page.input_value("[data-arg=ignoreErrors]") == "", "a Boolean nobody touched has a value"
    shown, raw = typed(page, gds, {"fileName": "nofile.bin"})
    assert raw is None, "RemoveFile was sent with a Boolean nobody chose"
    page.select_option("[data-arg=ignoreErrors]", "true")
    assert page.input_value("#command-string") == 'FileHandling.fileManager.RemoveFile, "nofile.bin", true'
    shown, raw = typed(page, gds, {"fileName": "nofile.bin"})
    assert raw is not None and raw.hex() in untouched, raw and raw.hex()
    for text, elements in (("Ref.typeDemo.CHOICES, [ONE]", (0, 0)), ("Ref.typeDemo.CHOICES, [ONE, TWO]", (0, 1)),
                           ("Ref.typeDemo.CHOICES, [ONE]", (0, 1))):
        page.fill("#command-string", text)
        page.press("#command-string", "Tab")
        shown, raw = typed(page, gds, {})
        assert raw is not None and raw.endswith(struct.pack(">ii", *elements)), (text, raw and raw.hex())
    assert raw.hex() in kept, raw.hex()


def test_the_tooltip_of_an_argument_is_its_type_and_description_and_an_enum_is_a_list(page, gds):
    choose(page, "CdhCore.events.SET_EVENT_FILTER")
    # The tooltip of an argument: its type, then what the dictionary says of it.
    described = {c["name"]: c for c in gds.client.dictionary()["commands"]}["CdhCore.events.SET_EVENT_FILTER"]["formalParams"][0]
    tip = page.get_attribute("select[data-arg=filterLevel]", "title")
    assert tip == f"{described['type']['name']}: {described['annotation']}", tip
    choose(page, NO_OP_STRING)
    assert page.get_attribute("[data-arg=arg1]", "title").startswith("string (at most 40 bytes): "), page.get_attribute("[data-arg=arg1]", "title")
    choose(page, "CdhCore.events.SET_EVENT_FILTER")
    options = page.eval_on_selector("select[data-arg=filterLevel]", "(s) => [...s.options].map((o) => o.value)")
    assert "WARNING_HI" in options and "ACTIVITY_LO" in options, options
    page.select_option("select[data-arg=filterLevel]", "ACTIVITY_LO")
    page.select_option("select[data-arg=filterEnabled]", "ENABLED")
    page.click("#command-send")
    expect(page.locator("#command-message")).to_contain_text("SET_EVENT_FILTER sent")


def test_a_string_longer_than_its_type_is_refused_and_an_empty_one_is_stored(page, gds):
    choose(page, NO_OP_STRING)
    page.fill("[data-arg=arg1]", "x" * 60)
    sent = len(flown(gds))
    page.click("#command-send")
    expect(page.locator("#command-message.error-text")).to_contain_text("exceeds maximum 40")
    assert len(flown(gds)) == sent, "a string of 60 characters was sent"
    page.fill("[data-arg=arg1]", "")
    page.click("#command-send")
    expect(page.locator("#command-message")).to_contain_text("CMD_NO_OP_STRING sent")
    wait_for("the empty string in the history", lambda: rows(page, "#command-history")[0]["string"] == f'{NO_OP_STRING}, ""', 10)
    assert rows(page, "#command-history")[0]["string"] == f'{NO_OP_STRING}, ""'


def test_the_history_keeps_the_newest_commands_up_to_a_count(page, gds):
    run(gds, NO_OP)
    expect(page.locator("#command-history tbody tr").first).to_be_visible()
    kept = page.evaluate("""() => {
        const tab = document.querySelector("commands-tab");
        const last = tab.history[0];
        // In pages, as the record API gives them.
        for (let n = 0; n <= 200000; n += 1000) tab.sent(Array.from({ length: 1000 }, (_, i) => ({ ...last, seq: `more-${n + i}` })));
        return [tab.history.length, tab.history[0].seq, tab.history.at(-1).seq]; }""")
    assert kept == [200000, "more-200999", "more-1000"], kept


def test_markup_in_a_string_is_shown_as_text_and_a_history_row_loads_and_resends(page, gds):
    choose(page, NO_OP_STRING)
    page.fill("[data-arg=arg1]", HTML)
    page.click("#command-send")
    expect(page.locator("#command-message")).to_contain_text("CMD_NO_OP_STRING sent")
    # The row comes with the record of the command, after the answer to the request.
    expect(page.locator("#command-history tbody tr:first-child td[data-col=string]")).to_have_text(f'{NO_OP_STRING}, "{HTML}"')
    history = rows(page, "#command-history")
    show(page, "events")
    page.wait_for_function("""() => [...document.querySelectorAll('#events-table td[data-col=name]')]
        .some((cell) => cell.textContent.endsWith('NoOpStringReceived'))""")
    # The event of the empty string sent above may be the last one for a moment.
    wait_for(
        "the event of the string that contains HTML",
        lambda: events_named(page, "NoOpStringReceived")[-1]["text"] == f"Received a NO-OP string={HTML}",
        10,
    )
    show(page, "logs")
    page.select_option("#logs-select", "fprime.event")
    expect(page.locator("#logs-text")).to_contain_text(HTML)
    injected = page.evaluate("""() => [window.injected === undefined,
        document.querySelectorAll('#tab img, #tab b, #tab script').length]""")
    assert injected == [True, 0], injected

    # Load and resend from the command history.
    show(page, "commands")
    page.click("#command-history tbody tr:first-child button[data-action=load]")
    assert page.input_value("[data-arg=arg1]") == HTML
    page.click("#command-history tbody tr:first-child button[data-action=resend]")
    page.wait_for_function(f"() => document.querySelectorAll('#command-history tbody tr').length === {len(history) + 1}")


def test_a_32_bit_float_is_shown_in_the_history_as_it_was_typed(page, gds):
    """`0.1` and `-3.4e38` sent as F32 were shown as `0.10000000149011612` and `-3.3999999521443642e+38`, the
    digits of the 64-bit number that carries them. What is sent, and sent again, is the same value."""
    page.fill("#command-string", "Ref.SG1.Settings, 1, 0.1, -3.4e38, SINE")
    page.press("#command-string", "Enter")
    page.click("#command-send")
    first = stored(page, gds)
    assert base64.b64decode(first["raw"]).endswith(struct.pack(">IffI", 1, 0.1, -3.4e38, 2)), first
    expect(page.locator("#command-history tbody tr:first-child td[data-col=string]")).to_have_text(
        "Ref.SG1.Settings, 1, 0.1, -3.4e+38, SINE")
    page.click("#command-history tbody tr:first-child button[data-action=resend]")
    again = stored(page, gds)
    assert again["seq"] != first["seq"] and again["raw"] == first["raw"], (first, again)


def test_a_command_the_gds_refuses_has_a_history_row(page, gds):
    """A float beyond F32: a row with its name and its arguments, as the Python page."""
    refused = TEST_CMD
    page.fill("#command-string", f"{refused}, 1, 2.5, 1")
    page.press("#command-string", "Tab")
    page.fill("[data-arg=arg2]", "1e39")
    page.wait_for_function("() => document.querySelector('commands-tab').dataset.history === 'loaded'")
    sent = len(rows(page, "#command-history"))
    page.click("#command-send")
    wait_for("the refused command in the history", lambda: len(rows(page, "#command-history")) == sent + 1, 10)
    row = rows(page, "#command-history")[0]
    assert row["string"] == f"{refused}, 1, 1e+39, 1" and row["outcome"].startswith("rejected"), row
    # Refused for its last argument: a float that is not a finite decimal number is listed as typed (`1_0.5` was
    # listed as 1, `0x10` as 0).
    for count, typed in enumerate(("1_0.5", "0x10", "1e400"), 2):
        page.fill("#command-string", f"{refused}, 1, {typed}, 300")
        page.press("#command-string", "Enter")
        page.click("#command-send")
        wait_for(f"the refused command {count} in the history", lambda: len(rows(page, "#command-history")) == sent + count, 10)
        row = rows(page, "#command-history")[0]
        assert row["string"] == f"{refused}, 1, {typed}, 300" and row["outcome"].startswith("rejected"), row


def test_a_refused_command_with_one_value_for_an_array_or_a_struct_has_a_history_row(page, gds):
    """Any client can give one value where an array or a struct is expected: the GDS refuses it and keeps the
    record, and the row shows the value as it was given."""
    page.wait_for_function("() => document.querySelector('commands-tab').dataset.history === 'loaded'")
    argument = {c["name"]: c["formalParams"][0]["name"] for c in gds.client.dictionary()["commands"] if c["formalParams"]}
    for name, value, text in (("Ref.typeDemo.CHOICES", "x", '"x"'), ("Ref.typeDemo.CHOICES", 5, "5"),
                              ("Ref.typeDemo.CHOICES", {"a": 1}, '{"a":1}'), ("Ref.typeDemo.CHOICE_PAIR", "x", '"x"'),
                              ("Ref.typeDemo.CHOICE_PAIR", ["ONE"], '["ONE"]')):
        with pytest.raises(ApiError, match="is not a"):
            gds.client.send_command(name, {argument[name]: value})
        expect(page.locator("#command-history tbody tr:first-child td[data-col=string]")).to_have_text(f"{name}, {text}")
        expect(page.locator("#command-history tbody tr:first-child td[data-col=outcome]")).to_contain_text("rejected")
        assert page.locator(".error-panel").count() == 0, page.locator(".error-panel").inner_text()
    # The form is still there, and takes the row as far as it can.
    page.click("#command-history tbody tr:first-child button[data-action=load]")
    choose(page, NO_OP)


def test_resend_of_a_history_row_does_not_depend_on_what_the_command_string_holds(page, gds):
    """A line with one argument too many is refused; Resend of a row sends that row, not the line."""
    first = gds.send(NO_OP)["seq"]
    # The row of that command, not one of a test before: it is stored, and the list has stopped moving.
    expect(page.locator(f'#command-history tbody tr:first-child[data-row="{first}"] td[data-col=string]')).to_have_text(NO_OP)
    page.fill("#command-string", f"{NO_OP}, extra")
    page.press("#command-string", "Enter")
    expect(page.locator("#command-string-error")).to_be_visible()
    count = len(gds.records(COMMAND))
    page.click("#command-history tbody tr:first-child button[data-action=resend]")
    expect(page.locator("#command-message")).to_contain_text("CMD_NO_OP sent (record")
    # A record is stored after its route answers: its row is waited for before the records are counted.
    again = listed(page)
    assert [r["seq"] for r in gds.records(COMMAND)][count:] == [again]


def test_resend_pressed_twice_sends_the_command_once(page, gds):
    """As `Send Command`, which is disabled until the GDS answers: the second press of a double click sent the
    command a second time."""
    first = gds.send(NO_OP)["seq"]
    # A record is stored after its route answers: the row of that command is waited for before the records are counted.
    row = page.locator(f'#command-history tbody tr[data-row="{first}"]')
    expect(row).to_contain_text(NO_OP)
    before, sent = len(gds.records(COMMAND)), len(flown(gds))
    row.locator("[data-action=resend]").dblclick()
    expect(page.locator("#command-message")).to_contain_text("CMD_NO_OP sent (record")
    page.wait_for_function("() => !document.querySelector('commands-tab').sending")
    # And the row of the command sent again: its record came in the count of the next test.
    again = listed(page)
    assert [r["seq"] for r in gds.records(COMMAND)][before:] == [again], "the second press sent the command again"
    assert len(flown(gds)) == sent + 1
    expect(row.locator("[data-action=resend]")).to_be_enabled()


def test_a_float_its_field_cannot_show_is_refused_or_shown_as_the_value_stored(page, gds):
    """A number input holds no `inf`, `nan`, `+1.5` or `5.`: the field was empty and unmarked, and Send sent the
    text of the Command String. The first two are refused with the field marked, from the line and from a
    history row; the others are written as the same value."""
    sent = len(flown(gds))
    field = page.locator("[data-arg=arg2]")

    def refused(text):
        expect(field).to_have_value("")
        expect(field).to_have_class(re.compile("invalid"))
        page.click("#command-send")
        expect(page.locator("#command-message.error-text")).to_contain_text(
            f"CMD_TEST_CMD_1 was not sent: the page cannot send {text} for a float")
        expect(page.locator("#command-message")).to_contain_text("fprime-gk command-send")
        assert len(flown(gds)) == sent, f"{text} went out from an empty field"

    for text in ("inf", "-Infinity", "nan", "NaN"):
        choose(page, TEST_CMD)
        page.fill("#command-string", f"{TEST_CMD}, 1, {text}, 3")
        page.press("#command-string", "Enter")
        expect(page.locator("[data-arg=arg1]")).to_have_value("1")
        refused(text)
        assert page.input_value("#command-string") == f"{TEST_CMD}, 1, {text}, 3"
    # The value typed in the field replaces it: the mark goes and the command is sent.
    field.fill("2.5")
    expect(field).not_to_have_class(re.compile("invalid"))
    page.click("#command-send")
    expect(page.locator("#command-message")).to_contain_text("CMD_TEST_CMD_1 sent")
    wait_for("the command sent", lambda: len(flown(gds)) == sent + 1, 10)
    sent += 1
    # A history row that holds one, sent by another client.
    gds.send(TEST_CMD, 1, "inf", 3)
    wait_for("the command of the client", lambda: len(flown(gds)) == sent + 1, 10)
    sent += 1
    row = page.locator("#command-history tbody tr").first
    expect(row).to_contain_text("Infinity")
    page.click("#command-clear")
    row.locator("[data-action=load]").click()
    expect(page.locator("[data-arg=arg1]")).to_have_value("1")
    refused(page.input_value("#command-string").split(", ")[2])
    # The same value in another writing is shown, and sent.
    for text, shown, value in (("+1.5", "1.5", 1.5), ("5.", "5", 5.0), ("-.5e1", "-.5e1", -5.0)):
        page.fill("#command-string", f"{TEST_CMD}, 1, {text}, 3")
        page.press("#command-string", "Enter")
        expect(field).to_have_value(shown)
        expect(field).not_to_have_class(re.compile("invalid"))
        expect(page.locator("#command-string")).to_have_value(f"{TEST_CMD}, 1, {shown}, 3")
        page.click("#command-send")
        assert base64.b64decode(stored(page, gds)["raw"]).endswith(struct.pack(">ifB", 1, value, 3))
        sent += 1
    assert len(flown(gds)) == sent


def test_the_command_string_written_for_a_text_that_ends_with_a_backslash_is_read_back(page, gds):
    """A backslash is written twice, so the one before the closing quote does not hide it."""
    choose(page, "FileHandling.fileManager.MoveFile")
    page.fill('[data-arg="sourceFileName"]', "C:\\dir\\")
    page.fill('[data-arg="destFileName"]', "b")
    line = page.input_value("#command-string")
    assert line.endswith('"C:\\\\dir\\\\", "b"'), line
    # The operator changes the last argument in the line.
    page.fill("#command-string", line[:-2] + 'c"')
    page.press("#command-string", "Enter")
    expect(page.locator('[data-arg="destFileName"]')).to_have_value("c")
    assert page.input_value('[data-arg="sourceFileName"]') == "C:\\dir\\"
    assert page.locator("#command-string-error").count() == 0, page.locator("#command-string-error").inner_text()
    # The history writes the text the same way, and the row gives it back to the form.
    page.click("#command-send")
    expect(page.locator("#command-history tbody tr:first-child td[data-col=string]")).to_have_text(line[:-2] + 'c"')
    page.fill('[data-arg="sourceFileName"]', "")
    page.click("#command-history tbody tr:first-child button[data-action=load]")
    expect(page.locator('[data-arg="sourceFileName"]')).to_have_value("C:\\dir\\")


def nothing_else_reached_ref(gds, start, sent):
    """Ref dispatched nothing since `start` but the marker command sent now, which is the one new record."""
    settled(gds)
    assert len(dispatched_since(gds, start)) == 1 and len(flown(gds)) == sent + 1, (dispatched_since(gds, start), sent)


def press_send(page):
    """Press and release the mouse on the send button, the focus where it is."""
    box = page.locator("#command-send").bounding_box()
    page.mouse.move(box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
    page.mouse.down()
    page.mouse.up()


def test_one_click_sends_the_line_typed_for_another_command(page, gds):
    """The keys are typed and the button is pressed and released with the mouse, with the focus still in the
    `Command String`: the form of the line has more inputs, so the button is lower once the line is read."""
    choose(page, NO_OP)
    sent = len(flown(gds))
    page.click("#command-string")
    page.keyboard.press("ControlOrMeta+a")
    page.keyboard.type(f'{NO_OP_STRING}, "hello"')
    press_send(page)
    record = stored(page, gds)
    assert (record["body"]["name"], record["body"]["args"]) == (NO_OP_STRING, {"arg1": "hello"}), record
    wait_for("the one command", lambda: len(flown(gds)) == sent + 1, 10)


@pytest.mark.parametrize("line, completed, args", [
    ('Ref.typeDemo.CHOICES, ["RED"]', "Ref.typeDemo.CHOICES, [RED, TWO]", {"choices": ["RED", "TWO"]}),
    ('Ref.typeDemo.CHOICE_PAIR, {"firstChoice": "TWO"}', "Ref.typeDemo.CHOICE_PAIR, {firstChoice: TWO, secondChoice: ONE}",
     {"choices": {"firstChoice": "TWO", "secondChoice": "ONE"}}),
])
def test_a_line_of_another_command_that_the_page_completes_is_shown_whole_before_it_is_sent(page, gds, line, completed, args):
    """The element or the member the line leaves out comes from the form of that command, which is not on the
    screen: the click that reads the line sends nothing and says so, and the next one sends what is shown."""
    name = line.split(",")[0]
    if name.endswith("CHOICES"):
        choose(page, name)
        page.select_option('[data-arg="choices[1]"]', "TWO")
    choose(page, NO_OP)
    sent = len(gds.records(COMMAND))
    page.click("#command-string")
    page.keyboard.press("ControlOrMeta+a")
    page.keyboard.type(line)
    press_send(page)
    expect(page.locator("#command-message.error-text")).to_contain_text(f"Nothing was sent: the Command String does not give every value of {name}")
    expect(page.locator("#command-string")).to_have_value(completed)
    assert len(gds.records(COMMAND)) == sent, gds.records(COMMAND)[sent:]
    press_send(page)
    record = stored(page, gds)
    assert (record["body"]["name"], record["body"]["args"]) == (name, args), record
    assert len(gds.records(COMMAND)) == sent + 1


def test_a_command_string_that_is_no_command_sends_nothing_and_says_why(page, gds):
    """After a command was loaded and sent: the send button sends nothing (no command record in the GDS, no
    command dispatched by Ref), and the page says so."""
    send_test_command(page)
    start, sent = settled(gds), len(flown(gds))
    for text in ("", "   ", 'CdhCore.cmdDisp.CMD_NO_OP_STRING, "unfinished', "CdhCore.cmdDisp.CMD_TEST_CMD_1, 5, , 7",
                 "Nope.cmd.DOES_NOT_EXIST", "CdhCore.cmdDisp.CMD_NO_OP_STRING", "FileHandling.fileManager.RemoveFile, a"):
        choose(page, TEST_CMD)
        for key, value in (("arg1", "5"), ("arg2", "1.5"), ("arg3", "7")):
            page.fill(f"[data-arg={key}]", value)
        page.fill("#command-string", text)
        page.press("#command-string", "Tab")
        assert page.locator("#command-send").count() == 1, f"{text!r}: no send button"
        page.click("#command-send")
        expect(page.locator("#command-message.error-text, #command-string-error, #command-unknown").first).to_be_visible()
        assert len(flown(gds)) == sent, f"{text!r} then the send button: a command went out"
    nothing_else_reached_ref(gds, start, sent)


def test_a_command_string_with_one_argument_too_many_is_refused_with_its_message(page, gds):
    """Refused as on the command line; nothing is sent and the line stays as typed (the Python page sends the
    command without the last argument)."""
    start, sent = settled(gds), len(flown(gds))
    for name, line, takes in (
            (NO_OP, "CdhCore.cmdDisp.CMD_NO_OP, 5", 0),
            ("CdhCore.cmdDisp.CMD_NO_OP_STRING", 'CdhCore.cmdDisp.CMD_NO_OP_STRING, "a", 5', 1),
            (TEST_CMD, "CdhCore.cmdDisp.CMD_TEST_CMD_1, 5, 1.5, 7, 8", 3),
            ("Ref.typeDemo.CHOICES", 'Ref.typeDemo.CHOICES, ["ONE", "TWO"], 5', 1),
            ("Ref.typeDemo.CHOICE_PAIR", 'Ref.typeDemo.CHOICE_PAIR, {"firstChoice": "ONE", "secondChoice": "TWO"}, 5', 1)):
        for enter in (True, False):
            choose(page, name)
            page.fill("#command-string", line)
            page.press("#command-string", "Enter" if enter else "Tab")
            expect(page.locator("#command-string-error")).to_have_text(f"{name} takes {takes} arguments, {takes + 1} given")
            assert page.input_value("#command-string") == line
            page.click("#command-send")
            expect(page.locator("#command-message.error-text, #command-string-error").first).to_be_visible()
            assert len(flown(gds)) == sent, f"{line!r} then the send button: a command went out"
    nothing_else_reached_ref(gds, start, sent)


def test_the_error_of_a_command_string_goes_when_the_form_is_used_again(page, gds):
    """The message under the Command String and its red border are about the line typed: an argument edited,
    `Clear Arguments` or another command chosen ends them, and the command sent from the form leaves none."""
    wrong = (f'{TEST_CMD}, "unfinished', f"{TEST_CMD}, 5, 1.5, 7, 8")
    uses = (lambda: page.fill("[data-arg=arg1]", "6"), lambda: page.click("#command-clear"), lambda: choose(page, NO_OP))
    for line in wrong:
        for use in uses:
            choose(page, TEST_CMD)
            page.fill("#command-string", line)
            page.press("#command-string", "Tab")
            expect(page.locator("#command-string-error")).to_be_visible()
            use()
            expect(page.locator("#command-string-error")).to_have_count(0)
            assert "invalid" not in (page.get_attribute("#command-string", "class") or ""), (line, "still marked")
    choose(page, TEST_CMD)
    page.fill("#command-string", wrong[0])
    page.press("#command-string", "Tab")
    for key, value in (("arg1", "5"), ("arg2", "1.5"), ("arg3", "7")):
        page.fill(f"[data-arg={key}]", value)
    page.click("#command-send")
    expect(page.locator("#command-message")).to_contain_text("CMD_TEST_CMD_1 sent")
    expect(page.locator("#command-string-error")).to_have_count(0)


def test_a_command_string_with_more_than_its_type_takes_is_refused_and_sends_nothing(page, gds):
    """A member the struct has not, more elements than the array has, a struct for one value: refused as by the
    API, the line left as typed, where the form was sent with other values than the line showed."""
    start, sent = settled(gds), len(flown(gds))
    for name, line, message in (
            ("Ref.typeDemo.CHOICE_PAIR", "Ref.typeDemo.CHOICE_PAIR, {firstchoice: RED, secondChoice: ONE}", "has no member firstchoice"),
            ("Ref.typeDemo.CHOICES", "Ref.typeDemo.CHOICES, [ONE, ONE, RED, BLUE]", "4 elements given for an array of 2"),
            (NO_OP_STRING, f"{NO_OP_STRING}, {{a: 1}}", "a struct is given for one value"),
            (NO_OP_STRING, f"{NO_OP_STRING}, [a]", "an array is given for one value")):
        for shown in (name, NO_OP):
            choose(page, shown)
            page.fill("#command-string", line)
            page.press("#command-string", "Tab")
            page.click("#command-send")
            expect(page.locator("#command-message")).to_be_visible()
            assert len(flown(gds)) == sent, f"{line!r} then the send button: a command went out"
            expect(page.locator("#command-string-error")).to_contain_text(message)
            assert page.input_value("#command-string") == line
            assert page.input_value("#command-select") == shown
    # A member or an element left out keeps what the form holds, as before.
    choose(page, "Ref.typeDemo.CHOICES")
    page.fill("#command-string", "Ref.typeDemo.CHOICES, [RED]")
    page.press("#command-string", "Tab")
    expect(page.locator("#command-string")).to_have_value("Ref.typeDemo.CHOICES, [RED, ONE]")
    assert page.locator("#command-string-error").count() == 0
    nothing_else_reached_ref(gds, start, sent)


def test_a_history_row_loaded_is_selected_in_the_list_and_a_boolean_is_a_list(page, gds):
    send_test_command(page)
    choose(page, NO_OP)
    page.click("#command-history tbody tr:has-text('CMD_TEST_CMD_1') button[data-action=load] >> nth=0")
    assert page.input_value("#command-select") == TEST_CMD, "the list does not show the row loaded"
    assert page.eval_on_selector_all("#command-form select[data-arg] option", "(all) => all.length") == 0
    choose(page, "FileHandling.fileManager.RemoveFile")
    options = page.eval_on_selector_all("#command-form select[data-arg] option", "(all) => all.map((o) => o.textContent)")
    # An empty entry is first as long as nobody chose.
    assert [option for option in options if option] == ["True", "False"], options


def test_the_command_search_reads_names_only_and_is_cleared_by_a_history_row(page, gds):
    send_test_command(page)
    page.fill("#command-filter", "0x1000000")
    assert page.inner_text("#command-none") == "Sorry, no matching options.", "an opcode is searched"
    box = page.locator("#command-none").bounding_box()
    assert page.is_visible("#command-none") and box["width"] > 50 and box["height"] > 8, f"the text is not on screen: {box}"
    assert page.evaluate("""(b) => document.elementFromPoint(b.x + 5, b.y + b.height / 2).closest('#command-none') !== null""", box), \
        "the text is covered"
    page.screenshot(path=f"{gds.out}/no-matching-options.png")
    assert page.eval_on_selector_all("#command-select option", "(all) => all.length") == 0
    page.fill("#command-filter", "zzz")
    page.click("#command-history tbody tr:has-text('CMD_TEST_CMD_1') button[data-action=load] >> nth=0")
    assert page.input_value("#command-filter") == "", "the search text stays after a history row is loaded"
    assert page.input_value("#command-select") == TEST_CMD, "nothing is selected after the load"
    page.fill("#command-filter", "no_op_str")
    assert page.eval_on_selector_all("#command-select option", "(all) => all.map((o) => o.value)") == ["CdhCore.cmdDisp.CMD_NO_OP_STRING"]
    page.fill("#command-filter", "")


def test_an_empty_input_is_marked_when_another_is_out_of_range(page, gds):
    """One U8 left empty and one holding 300: nothing is sent and the empty input is marked."""
    choose(page, "Ref.typeDemo.CHOICES_WITH_FRIENDS")
    fields = page.locator("#command-form [data-arg]")
    kinds = fields.evaluate_all("(all) => all.map((e) => e.tagName)")
    numbers = [i for i, kind in enumerate(kinds) if kind == "INPUT"]
    assert len(numbers) == 2, kinds
    fields.nth(numbers[1]).fill("300")
    page.click("#command-send")
    expect(page.locator("#command-message.error-text")).to_contain_text("an argument has no value")
    marked = fields.evaluate_all("(all) => all.map((e) => e.classList.contains('invalid'))")
    assert [i for i, mark in enumerate(marked) if mark] == [numbers[0]], marked


def test_what_was_said_of_a_refused_send_goes_when_an_argument_is_edited(page, gds):
    """The red line stayed under the form while the value it was about was corrected."""
    choose(page, TEST_CMD)
    page.fill("[data-arg=arg1]", "not a number")
    page.fill("[data-arg=arg2]", "2.5")
    page.fill("[data-arg=arg3]", "3")
    page.click("#command-send")
    expect(page.locator("#command-message.error-text")).to_contain_text("CMD_TEST_CMD_1 was not sent: argument arg1")
    page.fill("[data-arg=arg1]", "1")
    expect(page.locator("#command-message")).to_have_count(0)
    # What is said of a command that was sent stays while the form is used again.
    page.click("#command-send")
    expect(page.locator("#command-message")).to_contain_text("CMD_TEST_CMD_1 sent (record")
    page.fill("[data-arg=arg1]", "2")
    expect(page.locator("#command-message")).to_contain_text("CMD_TEST_CMD_1 sent (record")


def test_show_parameter_commands_lists_or_hides_them(page, gds):
    """Ticked at start; without it the _PRM_SET and _PRM_SAVE commands leave the list, but for the one selected."""
    listed = lambda: page.eval_on_selector_all("#command-select option", "(all) => all.map((o) => o.value)")
    parameter = lambda names: [n for n in names if n.endswith("_PRM_SET") or n.endswith("_PRM_SAVE")]
    assert page.is_checked("#show-parameter-commands")
    everything = listed()
    assert len(parameter(everything)) >= 2, everything
    choose(page, parameter(everything)[0])
    page.uncheck("#show-parameter-commands")
    assert listed() == [n for n in everything if n not in parameter(everything)[1:]], listed()
    choose(page, NO_OP_STRING)
    assert parameter(listed()) == [] and len(listed()) == len(everything) - len(parameter(everything))
    page.check("#show-parameter-commands")
    assert listed() == everything


def test_the_page_gives_a_command_the_deadline_of_its_own_wait(page, gds):
    """The page waits 5 s for the answer of a send: the GDS drops within the same time a command it could not
    write to the link, so that it does not go out after the page said it did not know."""
    show(page, "commands")
    choose(page, NO_OP)
    with page.expect_request(lambda request: request.method == "POST" and "/api/v1/commands" in request.url) as sent:
        page.click("#command-send")
    assert sent.value.url.endswith("/api/v1/commands?deadline=5")
    expect(page.locator("#command-message")).to_contain_text("sent (record")
