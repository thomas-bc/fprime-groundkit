"""The Channels tab against Ref: values that follow the telemetry, the component list, Edit View, the columns."""
import json
import re
import urllib.parse

from playwright.sync_api import expect

from lib.gds import CHANNEL
from pages import COUNTER, NO_OP, array_channel, counter, refuse_once, rows, run, show, sort_and_hide_columns


def shown(page):
    """The Channels tab, once the values the GDS holds are in the table."""
    show(page, "channels")
    page.wait_for_function("() => document.querySelector('channels-tab').dataset.history === 'loaded'")
    page.wait_for_function(f"""() => [...document.querySelectorAll('#channels-table td[data-col=name]')]
        .some((cell) => cell.textContent === '{COUNTER}')""")


NEWEST = "Math.max(...[...document.querySelectorAll('#channels-table tbody tr')].map((row) => Number(row.dataset.row)))"


def test_a_sample_older_than_a_minute_is_marked_stale_in_its_age_cell(page):
    shown(page)
    age = page.locator(f"#channels-table tr:has(td[data-col=name]:text-is('{COUNTER}')) td[data-col=age] .stale")
    assert age.count() == 0
    # Two minutes later by both clocks: the page is kept from measuring the difference between them again.
    page.evaluate("() => { window.gds.clock.measure = () => {}; window.realNow = Date.now; Date.now = () => window.realNow() + 120000; }")
    expect(age).to_have_count(1)
    expect(age).to_contain_text("· stale")
    page.evaluate("() => { Date.now = window.realNow; }")
    expect(age).to_have_count(0)


def test_the_age_is_counted_with_the_clock_of_the_gds_not_the_one_of_the_browser(page):
    """With the browser 10 minutes ahead every sample was stale; behind, a sample of any age was `0 s` and none was.
    The same when the clock of the browser is set while the page is open."""
    shown(page)
    age = page.locator(f"#channels-table tr:has(td[data-col=name]:text-is('{COUNTER}')) td[data-col=age]")
    for minutes in (10, -10):
        page.add_init_script(f"window.realNow = window.realNow || Date.now.bind(Date); Date.now = () => window.realNow() + {minutes * 60000};")
        page.reload()
        shown(page)
        expect(age).to_have_text(re.compile(r"^[1-5]?\d s$"))
        # The difference is known to the second: the GDS gives its time in whole seconds.
        assert abs(page.evaluate("() => window.gds.clock.offset") + minutes * 60000) < 2000
        # The clock of the browser is set while the page is open: the difference is measured again.
        page.evaluate(f"() => {{ Date.now = () => window.realNow() + {minutes * 60000 + 120000}; }}")
        page.wait_for_function(f"() => Math.abs(window.gds.clock.offset + {minutes * 60000 + 120000}) < 2000")
        expect(age).to_have_text(re.compile(r"^[1-5]?\d s$"))


def test_without_display_last_received_a_later_sample_is_still_shown(page):
    """The box is ticked at first. (A sample with an earlier time is not sent by Ref: that part of the rule
    is not checked here.)"""
    shown(page)
    expect(page.locator("label", has_text="Show the last sample received")).to_be_visible()
    assert page.is_checked("#channels-last-received")
    page.uncheck("#channels-last-received")
    seen = page.evaluate(NEWEST)
    page.wait_for_function(f"() => {NEWEST} > {seen}")


def test_values_update_while_the_page_stays_open(page, gds):
    shown(page)
    before = counter(page)
    for _ in range(4):
        run(gds, NO_OP)
    page.wait_for_function(f"""() => [...document.querySelectorAll('#channels-table tbody tr')].some((row) =>
        row.querySelector('[data-col=name]').textContent === '{COUNTER}'
        && Number(row.querySelector('[data-col=value]').textContent) >= {before + 4})""")


def test_the_component_list_keeps_one_component_and_an_array_opens_into_its_members(page, gds):
    shown(page)
    component, array = array_channel(gds)
    page.select_option("#channels-component", component)
    page.wait_for_function("""(prefix) => [...document.querySelectorAll('#channels-table td[data-col=name]')]
        .every((cell) => cell.textContent.startsWith(prefix))""", arg=component + ".")
    listed = rows(page, "#channels-table")
    assert listed and all(r["name"].startswith(component + ".") for r in listed), listed
    assert all(re.fullmatch(r"\d+ (s|min)( · stale)?", r["age"]) for r in listed), listed
    members = page.locator("#channels-table tbody tr", has=page.locator("td[data-col=name]", has_text=array.rsplit(".", 1)[1]))
    assert not members.locator(".members").is_visible()
    members.locator("summary").click()
    # The table is drawn again when a value arrives: the array stays open.
    seen = page.evaluate(NEWEST)
    page.wait_for_function(f"() => {NEWEST} > {seen}")
    expect(members.locator(".members")).to_be_visible()
    expect(members.locator(".members .key").nth(0)).to_have_text("0")
    expect(members.locator(".members .key").nth(1)).to_have_text("1")


def test_each_column_sorts_by_a_click_on_its_header_and_is_hidden_by_its_box(page):
    shown(page)
    sort_and_hide_columns(page, "channels", "channels-table", ["time", "ground", "id", "name", "value"], live=True)


def test_edit_view_keeps_the_channels_ticked(page, gds):
    """As the Python page: a box per channel, Clear, Save, Load, Done; with a view, only its channels are listed."""
    shown(page)
    other = next(r["body"]["name"] for r in gds.client.latest(CHANNEL) if r["body"]["name"] != COUNTER)
    every = page.locator("#channels-table tbody tr").count()
    names = page.locator("#channels-table tbody td[data-col=name]")
    boxes = "() => document.querySelectorAll('#channels-table tbody .in-view').length"
    page.click("#view-edit")
    page.wait_for_function(f"{boxes} > {every}")  # channels without a value too
    for control in ("view-clear", "view-save", "view-load", "view-done"):
        expect(page.locator(f"#{control}")).to_have_count(1)
    # One by its box, one by the box of the header; each once the filter left that channel alone.
    page.fill("#channels-filter", COUNTER)
    expect(names).to_have_text([COUNTER])
    page.locator("#channels-table tbody .in-view").first.check()
    page.fill("#channels-filter", other)
    expect(names).to_have_text([other])
    page.check("#view-all")
    page.wait_for_function("(count) => decodeURIComponent(document.querySelector('#view-save').href).split('\\n').length === count", arg=2)
    saved = urllib.parse.unquote(page.get_attribute("#view-save", "href").rsplit(",", 1)[1])
    assert sorted(saved.split("\n")) == sorted([COUNTER, other]), saved
    page.click("#view-done")
    page.wait_for_function(f"{boxes} === 0")
    assert sorted(r["name"] for r in rows(page, "#channels-table")) == sorted([COUNTER, other])
    page.click("#view-edit")
    page.click("#view-clear")
    page.click("#view-done")
    page.wait_for_function(f"() => document.querySelectorAll('#channels-table tbody tr').length >= {every}")


def test_a_view_loaded_from_a_file_holds_its_names_and_an_empty_file_is_no_view(page):
    """A file ends with a line break, and may hold nothing else: no channel is named ""."""
    shown(page)
    every = page.locator("#channels-table tbody tr").count()
    page.click("#view-edit")
    for text, view in ((f"{COUNTER}\n", [COUNTER]), ("\n", [])):
        page.locator("#view-load").set_input_files({"name": "current-view.txt", "mimeType": "text/plain", "buffer": text.encode()})
        page.wait_for_function("(view) => localStorage.getItem('gds.channels.view') === view", arg=json.dumps(view, separators=(",", ":")))
    page.click("#view-done")
    page.wait_for_function(f"() => document.querySelectorAll('#channels-table tbody tr').length >= {every}")


def test_a_view_that_names_no_channel_of_the_dictionary_says_so_instead_of_an_empty_table(page):
    """A view of another dictionary lists nothing: the tab says why and how to list the channels again."""
    shown(page)
    note = page.locator("#channels-view-unknown")
    expect(note).to_have_count(0)
    page.click("#view-edit")
    page.locator("#view-load").set_input_files({"name": "current-view.txt", "mimeType": "text/plain", "buffer": b"Nope.Nothing\n"})
    page.wait_for_function("() => localStorage.getItem('gds.channels.view') === '[\"Nope.Nothing\"]'")
    expect(note).to_have_count(0)  # while editing every channel is listed
    page.click("#view-done")
    expect(note).to_contain_text("The view names no channel of this dictionary (Nope.Nothing)")
    expect(page.locator("#channels-table tbody tr")).to_have_count(0)
    page.click("#view-edit")
    page.locator("#view-load").set_input_files(
        {"name": "current-view.txt", "mimeType": "text/plain", "buffer": f"Nope.Nothing\n{COUNTER}\n".encode()})
    page.click("#view-done")
    expect(page.locator("#channels-table td[data-col=name]")).to_have_text([COUNTER])
    expect(note).to_have_count(0)


def test_a_stored_view_that_is_not_a_list_of_names_is_no_view(page):
    """The storage of the browser may hold anything under the key of the view: the tab takes a list of names only."""
    shown(page)
    every = page.locator("#channels-table tbody tr").count()
    for stored in ("5", "[5]", '{"0":"a"}'):
        page.evaluate("(stored) => localStorage.setItem('gds.channels.view', stored)", stored)
        page.reload()
        page.wait_for_selector("body[data-ready=true]")
        shown(page)
        page.click("#view-edit")
        expect(page.locator("#view-save")).to_have_attribute("href", "data:text/plain;charset=utf-8,")
        page.click("#view-done")
        page.wait_for_function(f"() => document.querySelectorAll('#channels-table tbody tr').length >= {every}")
        assert page.locator(".error-panel").count() == 0, stored


def test_a_failed_read_of_the_latest_values_is_said_and_later_samples_are_shown(page, gds):
    """The GDS refuses the read of the latest values once: the tab stays, says so and follows the stream."""
    refuse_once(page, "**/api/v1/records/latest?*")
    show(page, "channels")
    expect(page.locator("#channels-error")).to_contain_text("The latest values could not be read (try later)")
    assert page.locator(".error-panel").count() == 0, page.locator(".error-panel").inner_text()
    run(gds, NO_OP)
    page.wait_for_function(f"""() => [...document.querySelectorAll('#channels-table td[data-col=name]')]
        .some((cell) => cell.textContent === '{COUNTER}')""")
