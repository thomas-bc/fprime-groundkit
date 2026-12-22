"""The shared table with 120,000 events, the header, the theme, a stored run and the problems of the Advanced tab.

No Ref: the check is the flight side of the link, so that it sends what it needs.
"""
import binascii
import csv
import json
import re
import socket
import struct
import zlib

import pytest
from playwright.sync_api import expect

from lib.gds import EVENT, Gds
from lib.process import wait_for
from pages import ELEMENTS, NO_OP, choose, flown, open_page, rows, show

MANY = 120000


def frame(payload):
    """A packet in the F Prime framing."""
    head = b"\xde\xad\xbe\xef" + struct.pack(">I", len(payload))
    return head + payload + struct.pack(">I", zlib.crc32(head + payload))


def event(identifier, seconds):
    """The packet of an event without arguments."""
    return frame(struct.pack(">HIHBII", 2, identifier, 0, 0, seconds, 0))


# Bytes without a start word, an event the dictionary does not have, a packet of no known type.
PROBLEMS = bytes(range(1, 200)) + frame(struct.pack(">HI", 2, 0x7FFFFFFF) + bytes(11)) + frame(struct.pack(">H", 99) + b"abc")


def flight(seconds):
    """A time as the page writes it without a base."""
    return f"{seconds}.000000"


def event_count(gds):
    """How many events the GDS has received in this run."""
    return gds.client.status()["counters"].get("kind.fprime.event", 0)


@pytest.fixture(scope="module")
def gds(groundkit_bin, dictionary_kept, module_out):
    """Run 1 holds three events and three problems; run 2, the live one, 120,000 events. `gds.link` is the flight side."""
    with open(dictionary_kept) as file:
        no_op = next(e for e in json.load(file)["events"] if e["name"] == "CdhCore.cmdDisp.NoOpReceived")
    start = lambda: Gds(groundkit_bin, module_out, "--framing", "fprime", "--database", f"{module_out}/runs.db", dictionary=dictionary_kept)  # noqa: E731
    gds = start()
    try:
        with socket.create_connection(("127.0.0.1", gds.link_port)) as link:
            link.sendall(b"".join(event(no_op["id"], n) for n in range(3)) + PROBLEMS)
            kinds = (EVENT, "raw.discarded", "gds.decode_error", "gds.unknown_packet")
            wait_for("run 1", lambda: [len(gds.records(kind)) for kind in kinds] == [3, 1, 1, 1])
    finally:
        gds.stop()
    gds = start()
    gds.no_op = no_op
    gds.link = socket.create_connection(("127.0.0.1", gds.link_port))
    try:
        gds.link.sendall(b"".join(event(no_op["id"], n) for n in range(MANY)))
        wait_for("the events", lambda: event_count(gds) == MANY, 120)
        yield gds
    finally:
        gds.link.close()
        gds.stop()


def events_loaded(page):
    show(page, "events")
    page.wait_for_function("() => document.querySelector('events-tab').dataset.history === 'loaded'", timeout=120000)


def test_the_header_reports_the_gds_and_the_link_and_the_dark_theme_is_kept(page, gds):
    expect(page.locator("#gds-state .badge")).to_have_text("running")
    expect(page.locator("#link-state .badge")).to_have_text("connected")
    background = "() => getComputedStyle(document.body).backgroundColor"
    assert page.evaluate(background) == "rgb(255, 255, 255)"
    page.click("#theme")
    assert page.evaluate(background) == "rgb(22, 25, 29)"
    page.reload()
    page.wait_for_selector("body[data-ready=true]")
    assert page.evaluate(background) == "rgb(22, 25, 29)" and page.get_attribute("html", "data-theme") == "dark"
    show(page, "events")
    page.wait_for_function("() => document.querySelector('events-tab').dataset.history === 'loaded'", timeout=120000)
    page.screenshot(path=f"{gds.out}/events-dark.png")
    page.click("#theme")
    assert page.evaluate(background) == "rgb(255, 255, 255)"


def test_only_a_page_of_many_events_is_in_the_document_and_every_action_answers_at_once(page, gds):
    events_loaded(page)
    total = event_count(gds)
    def shown(action, position):
        action()
        expect(page.locator("#events-position")).to_have_text(position)
        assert page.locator("#events-table tbody tr").count() <= 200  # what keeps an action quick: a page of rows
    position = lambda: page.locator("#events-position").text_content()
    times = lambda: [r["time"] for r in rows(page, "#events-table")]
    expect(page.locator("#events-position")).to_have_text(f"{total - 199}–{total} of {total}")
    expect(page.locator("#events-table tbody tr")).to_have_count(200)
    expect(page.locator("#events-follow")).to_have_attribute("aria-pressed", "true")
    shown(lambda: page.click("#events-first"), f"1–200 of {total}")
    shown(lambda: page.click("#events-next"), f"201–400 of {total}")
    shown(lambda: page.click("#events-previous"), f"1–200 of {total}")
    shown(lambda: page.click("#events-last"), f"{total - 199}–{total} of {total}")
    shown(lambda: page.select_option("#events-rows", "50"), f"{total - 199}–{total - 150} of {total}")
    shown(lambda: page.click("#events-last"), f"{total - 49}–{total} of {total}")
    shown(lambda: page.fill("#events-filter", f"{flight(MANY - 2)} -or- {flight(MANY - 1)}"), "1–2 of 2")
    shown(lambda: page.fill("#events-filter", ""), f"{total - 49}–{total} of {total}")
    assert page.get_attribute("#events-follow", "aria-pressed") == "false"  # a page was asked for: the table is held
    page.click("#events-table th[data-col=time]")
    page.click("#events-table th[data-col=time]")
    expect(page.locator("#events-table tbody tr:first-child td[data-col=time]")).to_contain_text(flight(MANY - 1))
    page.click("#events-table th[data-col=time]")
    # Held, the table does not move when events arrive; it says how many wait. Following again shows them.
    gds.link.sendall(event(gds.no_op["id"], MANY) + event(gds.no_op["id"], MANY + 1))
    expect(page.locator("#events-follow")).to_have_text("Follow latest (2 new)")
    assert position() == f"1–50 of {total}", position()  # sorted, the table went to its top and stays there
    page.click("#events-follow")
    expect(page.locator("#events-position")).to_have_text(f"{total - 47}–{total + 2} of {total + 2}")
    assert times()[-1] == flight(MANY + 1), times()[-1]


def test_the_filter_cuts_its_words_at_any_run_of_blanks(page, gds):
    """Two spaces or a tab beside `-or-` give no empty word, which is in every row; `-or-` with nothing after it adds none."""
    events_loaded(page)
    one, other = flight(MANY - 2), flight(MANY - 1)
    # Each text keeps another number of rows than the one before it, so that the position shown is of this text.
    for text, kept in ((f"{one}  -or- {other}", [one, other]), (f"{one} -or- ", [one]), (f"{one} -or-  {other}", [one, other]),
                       (f"{other}\tNoOpReceived", [other]), (f"{one}\t-or-\t{other}", [one, other])):
        page.fill("#events-filter", text)
        expect(page.locator("#events-position")).to_have_text(f"1–{len(kept)} of {len(kept)}")
        assert [r["time"] for r in rows(page, "#events-table")] == kept, text


def test_export_csv_gives_the_rows_the_filter_keeps_in_the_columns_shown(page, gds):
    events_loaded(page)
    page.fill("#events-filter", f"{flight(MANY - 2)} -or- {flight(MANY - 1)}")
    page.click("#events-columns summary")
    page.uncheck("#events-ground")
    page.click("#events-columns summary")
    with page.expect_download() as download:
        page.click("#events-export")
    assert download.value.suggested_filename == "events.csv"
    with open(download.value.path(), newline="") as file:
        exported = list(csv.reader(file))
    assert exported[0] == ["Event Time", "Event Id", "Event Name", "Event Severity", "Event Description"], exported[0]
    assert len(exported) == 3 and exported[1][2:] == ["CdhCore.cmdDisp.NoOpReceived", "ACTIVITY_HI", "Received a NO-OP command"]
    page.click("#events-columns summary")
    page.check("#events-ground")
    page.click("#events-columns summary")
    page.fill("#events-filter", "")


def test_an_exported_field_that_a_spreadsheet_would_run_as_a_formula_is_made_text(page):
    exported = page.evaluate("""async () => {
        const table = document.createElement("gds-table");
        const texts = ["=1+1", "+1+1", "-1+1", "@SUM(1)", "\\tx", "\\rx", '=HYPERLINK("a","b")', "a=b", "-1.5", "+3", "-2e-3", "-Infinity", "+Infinity", "-Infinity+1"];
        Object.assign(table, { name: "formulas", columns: [{ key: "a", title: "=A", text: (row) => row.text }], rows: texts.map((text) => ({ text })) });
        document.body.append(table);
        await table.updateComplete;
        const text = table.csv();
        table.remove();
        return text; }""")
    assert exported.split("\r\n") == ["'=A", "'=1+1", "'+1+1", "'-1+1", "'@SUM(1)", "'\tx", "\"'\rx\"", "\"'=HYPERLINK(\"\"a\"\",\"\"b\"\")\"",
                                      "a=b", "-1.5", "+3", "-2e-3", "-Infinity", "+Infinity", "'-Infinity+1", ""], exported


def test_the_other_tables_are_the_same_table(page, gds):
    """Dictionaries, Logs, Commanding history, Uplink and Downlink: filter, sort, pages, columns, export."""
    show(page, "dictionary")
    page.fill("#dictionary-filter", "CMD_NO_OP")
    expect(page.locator("#dictionary-table tbody tr")).to_have_count(2)
    listed = [r["name"] for r in rows(page, "#dictionary-table")]
    assert listed == [NO_OP, "CdhCore.cmdDisp.CMD_NO_OP_STRING"], listed
    page.click("#dictionary-table th[data-col=name]")
    page.click("#dictionary-table th[data-col=name]")
    # A column title takes the focus and sorts with Enter; the order is said to assistive technology.
    name = page.locator("#dictionary-table th[data-col=name]")
    expect(name).to_have_attribute("aria-sort", "descending")
    assert [r["name"] for r in rows(page, "#dictionary-table")] == listed[::-1]
    name.focus()
    page.keyboard.press("Enter")
    expect(name).to_have_attribute("aria-sort", "none")
    page.keyboard.press("Enter")
    expect(name).to_have_attribute("aria-sort", "ascending")
    assert [r["name"] for r in rows(page, "#dictionary-table")] == listed
    # Every control of the tab has a name: a label, a title, or its text.
    unnamed = page.evaluate("""() => [...document.querySelectorAll('main input:not([hidden]), main select, main textarea, main button')]
        .filter((e) => !(e.labels && e.labels.length) && !e.getAttribute('aria-label') && !e.title && !e.textContent.trim())
        .map((e) => e.outerHTML)""")
    assert unnamed == [], unnamed
    with page.expect_download() as download:
        page.click("#dictionary-export")
    assert open(download.value.path(), newline="").read().count("\r\n") == 3
    page.fill("#dictionary-filter", "")
    show(page, "logs")
    page.select_option("#logs-select", "fprime.event")
    # The page keeps the last 20,000 lines of a log.
    expect(page.locator("#logs-position")).to_have_text("19801–20000 of 20000", timeout=60000)
    page.wait_for_function("() => document.querySelector('logs-tab').dataset.loaded === 'fprime.event'", timeout=60000)
    # The download is the whole log, not what the page keeps.
    with page.expect_download() as download:
        page.click("#logs-download")
    assert download.value.suggested_filename == "fprime.event.log"
    with open(download.value.path()) as file:
        saved = file.readlines()
    assert len(saved) == event_count(gds) >= MANY and flight(0) in saved[0], (len(saved), saved[0])
    assert page.get_attribute("#logs-follow", "aria-pressed") == "true"
    page.fill("#logs-filter", flight(MANY - 1))
    expect(page.locator("#logs-text tbody tr")).to_have_count(1)
    page.fill("#logs-filter", "")
    for table in ("command-history", "uplink-table", "downlink-table"):
        show(page, {"command-history": "commands", "uplink-table": "uplink", "downlink-table": "downlink"}[table])
        name = page.get_attribute(f"#{table}", "name")
        assert [page.locator(f"gds-table#{table} #{name}-{part}").count() for part in ("filter", "columns", "position", "export")] == [1] * 4


def test_a_table_setting_the_browser_holds_in_another_type_is_not_used(page):
    """The browser keeps the columns hidden and the rows of a page; what it holds is not always what the table wrote."""
    show(page, "dictionary")
    expect(page.locator("#dictionary-table tbody tr").first).to_be_visible()
    position, titles = page.locator("#dictionary-position").text_content(), page.locator("#dictionary-table th").count()
    for hidden, size in (("5", '"abc"'), ('{"name": true}', "0"), ('"name"', "-5"), ("null", "7"), ("[]", "[50]")):
        page.evaluate("([hidden, size]) => { localStorage.setItem('gds.dictionary.hidden', hidden); localStorage.setItem('gds.dictionary.rows', size); }",
                      [hidden, size])
        page.reload()
        page.wait_for_selector("body[data-ready=true]")
        show(page, "dictionary")
        expect(page.locator("#dictionary-position")).to_have_text(position)
        expect(page.locator("#dictionary-table th")).to_have_count(titles)
        expect(page.locator("#dictionary-rows")).to_have_value("200")
    assert page.locator("#dictionary-table tbody tr").count() > 0


def test_the_arrow_of_a_sorted_column_points_up_when_its_values_go_up(page):
    """It pointed down for an ascending order and up for a descending one."""
    show(page, "channels")
    page.check("#channels-all")
    title = page.locator("#channels-table th[data-col=id]")
    title.click()
    expect(title).to_have_attribute("aria-sort", "ascending")
    expect(title.locator(".sort")).to_have_text("\u25B4")
    title.click()
    expect(title).to_have_attribute("aria-sort", "descending")
    expect(title.locator(".sort")).to_have_text("\u25BE")
    title.click()
    expect(title).to_have_attribute("aria-sort", "none")
    expect(title.locator(".sort")).to_have_count(0)


def test_a_sort_by_channel_id_puts_the_identifiers_in_the_order_of_their_numbers(page):
    """An identifier is written `0x` and hexadecimal digits: it is ordered by its value, not as text with numbers in it."""
    show(page, "channels")
    page.check("#channels-all")
    page.select_option("#channels-rows", "1000")
    page.click("#channels-table th[data-col=id]")
    expect(page.locator("#channels-table th[data-col=id]")).to_have_attribute("aria-sort", "ascending")
    shown = [int(r["id"], 16) for r in rows(page, "#channels-table")]
    # The dictionary has identifiers that differ where one has a letter and the other a digit.
    assert len(shown) > 10 and shown == sorted(shown), [(hex(a), hex(b)) for a, b in zip(shown, shown[1:]) if a > b][:3]
    page.click("#channels-table th[data-col=id]")
    expect(page.locator("#channels-table th[data-col=id]")).to_have_attribute("aria-sort", "descending")
    assert [int(r["id"], 16) for r in rows(page, "#channels-table")] == shown[::-1]


def channel(identifier, value):
    """The packet of a sample of a channel, `value` being its bytes."""
    return frame(struct.pack(">HIHBII", 1, identifier, 0, 0, 100, 0) + value)


def test_a_sort_by_channel_value_puts_the_numbers_in_the_order_of_their_values(page, gds, dictionary_kept):
    """Negative numbers, decimals, an exponent, and 64-bit integers that differ beyond what a number of the page holds."""
    with open(dictionary_kept) as file:
        ids = {c["name"]: c["id"] for c in json.load(file)["telemetryChannels"]}
    samples = {"ScalarI8Ch": (">b", -5), "ScalarI16Ch": (">h", -10), "ScalarI32Ch": (">i", 7), "ScalarF32Ch": (">f", 1.5),
               "ScalarF64Ch": (">d", 1.25), "Float1Ch": (">f", -0.5), "ScalarI64Ch": (">q", 2**53 + 1), "ScalarU64Ch": (">Q", 2**53)}
    gds.link.sendall(b"".join(channel(ids[f"Ref.typeDemo.{name}"], struct.pack(*sample)) for name, sample in samples.items()))
    show(page, "channels")
    expect(page.locator("#channels-table tbody tr")).to_have_count(len(samples))
    page.click("#channels-table th[data-col=value]")
    expect(page.locator("#channels-table th[data-col=value]")).to_have_attribute("aria-sort", "ascending")
    ordered = ["-10", "-5", "-0.5", "1.25", "1.5", "7", str(2**53), str(2**53 + 1)]
    assert [r["value"] for r in rows(page, "#channels-table")] == ordered
    page.click("#channels-table th[data-col=value]")
    expect(page.locator("#channels-table th[data-col=value]")).to_have_attribute("aria-sort", "descending")
    assert [r["value"] for r in rows(page, "#channels-table")] == ordered[::-1]


def test_a_sorted_column_has_its_empty_texts_then_its_numbers_by_value_then_its_other_texts(page):
    ordered = page.evaluate("""async () => {
        const table = document.createElement("gds-table");
        const texts = ["b", "2", "1e-7", "-10", "0x100302b", "", "1.5", "a10", "-5", "0x1000000", "1.25", "a9", "1e3", "12 V", "999"];
        Object.assign(table, { name: "mixed", plain: true, columns: [{ key: "a", title: "A", text: (row) => row.text }], rows: texts.map((text) => ({ text })) });
        document.body.append(table);
        await table.updateComplete;
        table.querySelector("th").click();
        await table.updateComplete;
        const ordered = [...table.querySelectorAll("td")].map((cell) => cell.textContent);
        table.remove();
        return ordered; }""")
    assert ordered == ["", "-10", "-5", "1e-7", "1.25", "1.5", "2", "999", "1e3", "0x1000000", "0x100302b", "12 V", "a9", "a10", "b"], ordered


def test_a_column_that_throws_for_one_row_leaves_the_other_rows_and_says_so_once(page, problems):
    """The text, the cell or the rank of a column of a plugin fails for one row: the row stays, shown, sorted, filtered and exported."""
    seen = page.evaluate("""async () => {
        const table = document.createElement("gds-table");
        const fail = (row) => { if (row.n === 2) throw new Error("column broken"); return row.n; };
        Object.assign(table, { name: "throws", columns: [
            { key: "n", title: "N", text: (row) => `n${row.n}` },
            { key: "text", title: "Text", text: fail },
            { key: "cell", title: "Cell", text: (row) => row.n, cell: fail },
            { key: "rank", title: "Rank", text: (row) => row.n, rank: (row) => -fail(row) },
        ], rows: [1, 2, 3].map((n) => ({ n })) });
        document.body.append(table);
        const cells = async () => {
            await table.updateComplete;
            return [...table.querySelectorAll("tbody tr")].map((tr) => [...tr.querySelectorAll("td")].map((td) => td.textContent));
        };
        const seen = { received: await cells() };
        table.querySelector("th[data-col=text]").click();
        seen.byText = await cells();
        table.querySelector("th[data-col=rank]").click();
        seen.byRank = await cells();
        table.text = "cannot";
        seen.filtered = await cells();
        seen.csv = table.csv();
        table.text = "n3";
        seen.other = await cells();
        table.remove();
        return seen; }""")
    unshown = "(cannot be shown)"
    assert seen["received"] == [["n1", "1", "1", "1"], ["n2", unshown, unshown, "2"], ["n3", "3", "3", "3"]], seen
    assert [row[0] for row in seen["byText"]] == ["n1", "n3", "n2"], seen
    assert [row[0] for row in seen["byRank"]] == ["n2", "n3", "n1"], seen
    assert seen["filtered"] == [["n2", unshown, unshown, "2"]], seen
    assert seen["csv"] == f"N,Text,Cell,Rank\r\nn2,{unshown},2,2\r\n", seen
    assert seen["other"] == [["n3", "3", "3", "3"]], seen
    # Each column says it once in the console, whatever the number of rows and of times the table is drawn.
    assert len(problems) == 3 and all("column broken" in problem for problem in problems), problems
    assert [key for key in ("text", "cell", "rank") if any(f"column {key} " in problem for problem in problems)] == ["text", "cell", "rank"]
    problems.clear()


def test_a_held_table_whose_owner_removes_as_many_rows_as_it_adds_counts_the_rows_that_arrive(page):
    """A tab keeps so many rows: once it has them, it removes an old row for each new one. Newest rows last, then first."""
    counts = page.evaluate("""async () => {
        const counts = [];
        for (const latest of ["last", "first"]) {
            const table = document.createElement("gds-table");
            const rows = [1, 2, 3, 4, 5].map((n) => ({ n }));
            const add = (from, to) => {
                for (let n = from; n <= to; n += 1) {
                    if (latest === "last") { rows.push({ n }); rows.shift(); } else { rows.unshift({ n }); rows.pop(); }
                }
                table.version = to;
                return table.updateComplete;
            };
            Object.assign(table, { name: "full", latest, columns: [{ key: "n", title: "N", text: (row) => row.n }], rows, version: 0 });
            document.body.append(table);
            await table.updateComplete;
            const follow = () => table.querySelector("#full-follow");
            follow().click();
            await table.updateComplete;
            counts.push(follow().textContent);
            await add(6, 8);
            counts.push(follow().textContent);
            // None of the rows held is left: every row of the table is new.
            await add(9, 12);
            counts.push(follow().textContent);
            table.remove();
        }
        return counts; }""")
    assert counts == ["Follow latest (0 new)", "Follow latest (3 new)", "Follow latest (5 new)"] * 2, counts


def test_a_row_that_arrives_gives_a_held_table_no_filtering_and_no_sorting_to_do(page, gds):
    """A sorted table is held: a row that arrives is counted, not shown. Without a filter of the tab, then with one."""
    events_loaded(page)
    ground = page.locator("#events-table th[data-col=ground]")
    ground.click()
    expect(ground).to_have_attribute("aria-sort", "ascending")
    expect(page.locator("#events-follow")).to_have_text("Follow latest (0 new)")
    # What takes the time of the page: a filter or a sort over the rows of the table.
    page.evaluate("""() => {
        window.passes = 0;
        for (const name of ["filter", "sort"]) {
            const real = Array.prototype[name];
            Array.prototype[name] = function (...given) { if (this.length > 1000) window.passes += 1; return real.apply(this, given); };
        } }""")
    gds.link.sendall(event(gds.no_op["id"], MANY + 2))
    expect(page.locator("#events-follow")).to_have_text("Follow latest (1 new)")
    assert page.evaluate("window.passes") == 0
    page.uncheck("#events-table input[data-severity=FATAL]")
    page.wait_for_function("() => window.passes > 0")
    page.evaluate("() => document.querySelector('#events-table').updateComplete.then(() => { window.passes = 0; })")
    gds.link.sendall(event(gds.no_op["id"], MANY + 3))
    expect(page.locator("#events-follow")).to_have_text("Follow latest (2 new)")
    assert page.evaluate("window.passes") == 0


def test_follow_latest_on_a_sorted_table_drops_the_sort_and_shows_the_newest_rows(page, gds):
    """The newest rows are at the end of the table only in the order received."""
    events_loaded(page)
    total = event_count(gds)
    time = page.locator("#events-table th[data-col=time]")
    time.click()
    time.click()
    expect(time).to_have_attribute("aria-sort", "descending")
    page.click("#events-follow")
    expect(page.locator("#events-follow")).to_have_text("Following latest")
    expect(time).to_have_attribute("aria-sort", "none")
    gds.link.sendall(event(gds.no_op["id"], MANY + 4))
    expect(page.locator("#events-position")).to_have_text(f"{total - 198}–{total + 1} of {total + 1}")
    assert rows(page, "#events-table")[-1]["time"] == flight(MANY + 4)


def test_advanced_lists_what_was_received_and_the_problems_which_clear_hides_for_good(page, gds):
    show(page, "advanced")
    total = event_count(gds)
    gds.link.sendall(PROBLEMS)
    expect(page.locator("#advanced-problems tbody tr")).to_have_count(3)
    found = rows(page, "#advanced-problems")
    assert [(r["kind"], r["problem"], r["packet"], r["bytes"]) for r in found] == [
        ("raw.discarded", "no start word", "", "199"),
        ("gds.decode_error", "event 2147483647 is not in the dictionary", "2", "17"),
        ("gds.unknown_packet", "no decoder matches", "99", "5")], found
    page.wait_for_function(f"""() => [...document.querySelectorAll('#advanced-kinds tbody tr')].some((row) =>
        row.querySelector('[data-col=kind]').textContent === 'fprime.event'
        && row.querySelector('[data-col=records]').textContent === '{total}')""")
    # The counts come with the status, which the page reads every second.
    page.wait_for_function("""() => [...document.querySelectorAll('#advanced-kinds tbody tr')].some((row) =>
        row.querySelector('[data-col=kind]').textContent === 'gds.unknown_packet'
        && row.querySelector('[data-col=records]').textContent === '1')""")
    received = {r["kind"]: r["records"] for r in rows(page, "#advanced-kinds")}
    assert (received["gds.decode_error"], received["gds.unknown_packet"], received["raw.discarded"]) == ("1", "1", "1"), received
    expect(page.locator("#advanced-link [data-field=storage]")).to_have_text("ok")
    page.click("#problems-clear")
    expect(page.locator("#advanced-problems tbody tr")).to_have_count(0)
    page.reload()
    page.wait_for_selector("body[data-ready=true]")
    show(page, "advanced")
    page.wait_for_selector("#advanced-kinds tbody tr")
    expect(page.locator("#advanced-problems tbody tr")).to_have_count(0)
    gds.link.sendall(frame(struct.pack(">H", 98)))
    expect(page.locator("#advanced-problems tbody tr")).to_have_count(1)
    assert len(gds.records("gds.unknown_packet")) == 2  # the GDS keeps its records
    page.screenshot(path=f"{gds.out}/advanced-problems.png")


def test_a_cleared_mark_the_browser_holds_that_is_not_a_number_is_not_used(page, gds):
    """What is cleared is read from the storage of the browser, which anything of this address can write: a
    text that is no sequence number ended the tab once the run had a problem."""
    for mark in ('"abc"', "1.5", "-1", "[3]", '{"seq": 1}'):
        page.evaluate("(mark) => localStorage.setItem(`gds.advanced.cleared.${gds.run.number}.${gds.run.started}`, mark)", mark)
        gds.link.sendall(frame(struct.pack(">H", 97)))
        page.reload()
        page.wait_for_selector("body[data-ready=true]")
        show(page, "advanced")
        expect(page.locator("#advanced-problems tbody tr").first).to_be_visible()


def test_advanced_lists_a_tm_frame_count_that_does_not_follow_the_last_one(browser, groundkit_bin, dictionary_kept, tmp_path):
    def idle(count):
        """A TM frame of 32 bytes (spacecraft 0x44, virtual channel 1) that holds idle data only."""
        frame = bytes([0x04, 0x42, 0, count]) + struct.pack(">H", 0x1800 | 0x7FE) + bytes(24)
        return frame + struct.pack(">H", binascii.crc_hqx(frame, 0xFFFF))

    options = ("--framing-ccsds-scid", "0x44", "--framing-ccsds-vcid", "1", "--framing-ccsds-frame-size", "32")
    gds = Gds(groundkit_bin, tmp_path, *options, dictionary=dictionary_kept)
    try:
        with socket.create_connection(("127.0.0.1", gds.link_port)) as link:
            link.sendall(idle(5) + idle(6) + idle(10))
            page = browser.new_page()
            page.goto(gds.url)
            page.wait_for_selector("body[data-ready=true]")
            show(page, "advanced")
            expect(page.locator("#advanced-problems tbody tr")).to_have_count(1)
            found = rows(page, "#advanced-problems")
            assert [(r["kind"], r["problem"], r["bytes"]) for r in found] == [
                ("gds.sequence_gap", "TM frames of virtual channel 1: count 10 received, 7 expected (3 missing)", "")], found
            page.close()
    finally:
        gds.stop()


def test_a_stored_run_is_shown_read_only_with_its_records(page, gds):
    """Run 1: its three events and its three problems, and nothing of the live run."""
    show(page, "advanced")
    assert page.locator("#run-select option").all_text_contents()[0].strip() == "Run 2 (live)"
    assert not page.locator("#stored-run").is_visible()
    page.select_option("#run-select", "1")
    # The page of that run, not the one being left.
    page.wait_for_url(f"{gds.url}/?run=1#Advanced")
    page.wait_for_selector("body[data-ready=true]")
    expect(page.locator("#stored-run")).to_be_visible()
    expect(page.locator("#advanced-problems tbody tr")).to_have_count(3)
    assert page.is_disabled("#link-disable")
    show(page, "events")
    expect(page.locator("#events-table tbody tr")).to_have_count(3)
    gds.link.sendall(event(gds.no_op["id"], 7))
    show(page, "commands")
    assert page.is_disabled("#command-send")
    show(page, "events")
    expect(page.locator("#events-table tbody tr")).to_have_count(3)  # nothing of the live run
    # The tabs that work on the live GDS only say so instead of showing it.
    for tab in ("uplink", "downlink", "charts", "logs", "sequences"):
        show(page, tab)
        expect(page.locator(f"[data-unavailable={tab}]")).to_contain_text("Not available while a stored run is shown")
        assert page.locator(ELEMENTS[tab]).count() == 0
    show(page, "events")
    page.screenshot(path=f"{gds.out}/stored-run.png")
    page.select_option("#run-select", "2")
    page.wait_for_url(f"{gds.url}/#Events")
    page.wait_for_selector("body[data-ready=true]")
    assert not page.locator("#stored-run").is_visible()
    show(page, "commands")
    assert page.is_enabled("#command-send")
    late = page.context.new_page()
    late.goto(f"{gds.url}/?run=9")
    expect(late.locator(".error-panel")).to_contain_text("the database holds no run 9")
    # It is said as what it is: no tab failed, and there is no stack to read.
    expect(late.locator(".error-panel h2")).to_have_text("Run 9 is not stored")
    assert "failed" not in late.locator(".error-panel").inner_text() and late.locator(".error-panel pre").count() == 0
    # The run selector still offers the runs stored: there was no way back but writing the address.
    expect(late.locator("#run-select option:checked")).to_have_text("Run 9 (not stored)")
    late.select_option("#run-select", "1")
    late.wait_for_selector("body[data-ready=true]")
    expect(late.locator("#stored-run")).to_be_visible()
    late.close()


def test_a_stream_the_server_ends_is_opened_again_after_the_last_record_delivered(page, gds):
    """Not when the tab ended it (UI-3). The stream of the downlink records is played by the page itself: the first
    socket delivers a record, says records were dropped and closes; the second delivers the next record."""
    page.add_init_script("""
        window.opened = [];
        const Real = window.WebSocket;
        window.WebSocket = function (url) {
            if (!url.includes("kind=fprime.file.downlink")) return new Real(url);
            const socket = { close() { setTimeout(() => socket.onclose && socket.onclose({}), 0); } };
            const say = (data) => socket.onmessage && socket.onmessage({ data: JSON.stringify(data) });
            const nth = window.opened.push(url.split("?")[1]);
            setTimeout(() => {
                if (nth === 1) {
                    say({ type: "record", record: { seq: "5", run: gds.run.number } });
                    say({ type: "lagged", last_seq: "5" });
                    socket.close();
                } else if (nth === 2) say({ type: "record", record: { seq: "6", run: gds.run.number } });
            }, 0);
            return socket;
        };
    """)
    page.goto(gds.url)
    page.wait_for_selector("body[data-ready=true]")
    page.evaluate("""() => { window.seen = [];
        window.end = gds.records.follow({ kinds: ["fprime.file.downlink"], afterSeq: "3" }, (records) => window.seen.push(...records.map((r) => r.seq))); }""")
    page.wait_for_function("() => window.seen.length === 2", timeout=10000)
    opened = page.evaluate("window.opened")
    assert page.evaluate("window.seen") == ["5", "6"], page.evaluate("window.seen")
    assert opened == ["kind=fprime.file.downlink&after_seq=3", "kind=fprime.file.downlink&after_seq=5"], opened
    page.evaluate("() => window.end()")
    # Ended by the tab: a stream of another kind opened now is the next socket, with none of this kind before it.
    page.evaluate("""() => gds.records.follow({ kinds: ["fprime.file.downlink"], afterSeq: "9" }, () => {})""")
    page.wait_for_function("() => window.opened.length === 3")
    assert page.evaluate("window.opened")[2] == "kind=fprime.file.downlink&after_seq=9"


def test_a_stream_of_new_records_cut_before_its_first_record_is_opened_again_for_new_records(page, gds):
    """`follow` without `afterSeq` is for what arrives from now on, as the light of the header. The GDS ends
    what it replays on such a stream with `live` and `seq` "0": the page took 0 for the last record it had, and
    a stream cut before a record came was opened again after 0, for every record stored."""
    page.add_init_script("""
        window.sockets = [];
        window.live = 0;
        const Real = window.WebSocket;
        window.WebSocket = function (url) {
            const socket = new Real(url);
            socket.addEventListener("message", (m) => { window.live += JSON.parse(m.data).type === "live"; });
            window.sockets.push(socket);
            return socket;
        };
    """)
    page.goto(gds.url)
    page.wait_for_selector("body[data-ready=true]")
    expect(page.locator("#data-flow")).to_have_attribute("data-flow", "off", timeout=20000)
    page.evaluate("""() => { window.seen = [];
        gds.records.follow({ kinds: ["fprime.event"] }, (records) => window.seen.push(...records.map((r) => r.seq))); }""")
    first = page.evaluate("() => window.sockets.length")
    # Each stream has said that what follows is live, then the network is cut; the GDS stays.
    page.wait_for_function("() => window.live === window.sockets.length")
    page.evaluate("() => window.sockets.forEach((socket) => socket.close())")
    page.wait_for_function(f"() => window.sockets.length === {2 * first} && window.sockets.slice({first}).every((s) => s.readyState === 1)", timeout=20000)
    opened = page.evaluate("() => window.sockets.map((s) => s.url.split('?')[1])")
    new_only = sorted(query for query in opened[:first] if "after_seq" not in query)
    assert "kind=fprime.event" in new_only and sorted(query for query in opened[first:] if "after_seq" not in query) == new_only, opened
    newest = int(gds.client.status()["cursor"])
    gds.link.sendall(event(gds.no_op["id"], MANY + 50))
    page.wait_for_function(f"() => window.seen.includes('{newest + 1}')", timeout=10000)
    assert page.evaluate("window.seen") == [str(newest + 1)], len(page.evaluate("window.seen"))


def test_a_status_request_without_an_answer_does_not_replace_the_answers_that_came_after_it(page, gds):
    """The status is asked every second and a request waits 3 s: the one that gets no answer ends after two
    newer answers were shown. Its failure replaced them, and the header said the GDS was not answering."""
    expect(page.locator("#gds-state .badge")).to_have_text("running")
    page.evaluate("""() => { window.states = []; window.answers = 0;
        new MutationObserver(() => window.states.push(document.querySelector("#gds-state .badge").textContent))
            .observe(document.querySelector("#health"), { subtree: true, childList: true, characterData: true }); }""")
    lost = []

    def status(route):
        if not lost:
            lost.append(route)  # never answered: the page gives it up after 3 s
            return
        route.continue_()
        page.evaluate("window.answers += 1")

    page.route("**/api/v1/status", status)
    page.wait_for_function("() => window.answers >= 6", timeout=20000)
    page.unroute("**/api/v1/status")
    states = page.evaluate("window.states")
    assert "not answering" not in states, states


def test_a_page_open_across_a_restart_without_a_shared_database_moves_to_the_new_run(browser, groundkit_bin, dictionary_kept, tmp_path):
    """Each run has its own database by default, so the run after a restart is run 1 again: the page kept
    the events of the run that was over as the live ones and dropped those of the new run."""
    with open(dictionary_kept) as file:
        no_op = next(e for e in json.load(file)["events"] if e["name"] == "CdhCore.cmdDisp.NoOpReceived")["id"]

    def send(seconds):
        with socket.create_connection(("127.0.0.1", gds.link_port)) as link:
            link.sendall(b"".join(event(no_op, n) for n in seconds))
            wait_for("the events", lambda: event_count(gds) == len(seconds))

    gds = Gds(groundkit_bin, tmp_path, "--framing", "fprime", dictionary=dictionary_kept)
    try:
        send(range(100, 110))
        problems = []
        page = browser.new_page()
        page.on("pageerror", lambda error: problems.append(str(error)))
        page.goto(gds.url)
        page.wait_for_selector("body[data-ready=true]")
        events_loaded(page)
        assert [r["time"] for r in rows(page, "#events-table")] == [flight(n) for n in range(100, 110)]
        gds.stop()
        gds.start()
        assert gds.client.status()["run"] == 1
        send(range(200, 203))
        expect(page.locator("#notice")).to_contain_text(re.compile(r"The GDS was restarted: run 1, started [-0-9]{10} [:0-9]{8}, is over"), timeout=30000)
        page.wait_for_selector("body[data-ready=true]")
        events_loaded(page)
        wait_for("the events of the new run", lambda: [r["time"] for r in rows(page, "#events-table")] == [flight(n) for n in range(200, 203)])
        page.close()
        assert not problems, problems
    finally:
        gds.stop()


def test_a_page_open_across_a_restart_without_a_shared_database_sends_no_command_before_it_says_so(browser, groundkit_bin, dictionary_kept, tmp_path):
    """The page names the run it takes for the live one in what it sends, and a GDS that writes another run
    refuses it. Run 1 again after the restart was not another run: a command pressed before the page read
    the state of the new GDS was sent."""
    gds = Gds(groundkit_bin, tmp_path, "--framing", "fprime", dictionary=dictionary_kept)
    try:
        with socket.create_connection(("127.0.0.1", gds.link_port)):
            page = open_page(browser, gds.url, [])
            show(page, "commands")
            choose(page, NO_OP)
            # The instant between a restart and the next state the page reads: its state requests get no answer.
            # The page loaded again names no run in its first request.
            page.route(re.compile(r"/api/v1/status$"), lambda route: None if "x-groundkit-run" in route.request.headers else route.continue_())
            gds.stop()
        gds.start()
        assert gds.client.status()["run"] == 1
        with socket.create_connection(("127.0.0.1", gds.link_port)):
            wait_for("the link", lambda: gds.client.status()["link"]["state"] == "connected")
            page.click("#command-send")
            wait_for("the command refused or sent", lambda: page.locator("#notice").is_visible() or flown(gds))
            assert flown(gds) == [], "the command of a page that shows the GDS before went to the flight software"
            expect(page.locator("#notice")).to_contain_text(re.compile(r"The GDS was restarted: run 1, started [-0-9]{10} [:0-9]{8}, is over"), timeout=30000)
        page.context.close()
    finally:
        gds.stop()


def test_a_gds_without_the_events_plugin_has_a_page_that_asks_for_no_event(browser, groundkit_bin, dictionary_kept, tmp_path):
    """The top bar counts events and the dashboard shows them: without their kind, neither asks the GDS for any."""
    (tmp_path / "off.toml").write_text('disabled_plugins = ["events", "files", "sequences", "online", "repl"]\n')
    gds = Gds(groundkit_bin, tmp_path, "--config", tmp_path / "off.toml", dictionary=dictionary_kept)
    try:
        problems, asked = [], []
        page = browser.new_page()
        page.on("console", lambda message: problems.append(message.text) if message.type == "error" else None)
        page.on("request", lambda request: asked.append(request.url) if "kind=" in request.url else None)
        page.on("websocket", lambda socket: asked.append(socket.url))
        page.goto(gds.url)
        page.wait_for_selector("body[data-ready=true]")
        show(page, "advanced")
        expect(page.locator("#advanced-plugins tbody tr").first).to_be_visible()
        # The streams of the kinds this GDS has are open: those of the others would be by now.
        wait_for("the stream of the problems", lambda: any("kind=gds.decode_error" in url for url in asked))
        assert not [url for url in asked if "fprime.event" in url] and not problems, (asked, problems)
        # No count of events is shown where there are none; the errors of the page are still counted.
        assert page.locator("#counters span").all_text_contents() == ["GDS Errors: 0"]
        page.close()
    finally:
        gds.stop()


def test_a_gds_without_the_channels_plugin_has_a_page_that_follows_its_events(browser, groundkit_bin, dictionary_kept, tmp_path):
    """The light of the header follows events and channels: the kind that is there is followed without the other."""
    (tmp_path / "off.toml").write_text('disabled_plugins = ["channels", "charts"]\n')
    gds = Gds(groundkit_bin, tmp_path, "--config", tmp_path / "off.toml", "--framing", "fprime", dictionary=dictionary_kept)
    try:
        problems, asked = [], []
        with open(dictionary_kept) as file:
            no_op = next(e for e in json.load(file)["events"] if e["name"] == "CdhCore.cmdDisp.NoOpReceived")
        page = browser.new_page()
        page.on("console", lambda message: problems.append(message.text) if message.type == "error" else None)
        page.on("websocket", lambda socket: asked.append(socket.url))
        page.goto(gds.url)
        page.wait_for_selector("body[data-ready=true]")
        expect(page.locator("#data-flow")).to_have_attribute("data-flow", "off")
        assert page.locator("#counters span").all_text_contents() == ["WARNING HI: 0", "FATAL: 0", "GDS Errors: 0"]
        wait_for("the stream of the light", lambda: any(url.endswith("stream?kind=fprime.event") for url in asked))
        with socket.create_connection(("127.0.0.1", gds.link_port)) as link:
            link.sendall(event(no_op["id"], 1))
            expect(page.locator("#data-flow")).to_have_attribute("data-flow", "on", timeout=10000)
        assert not [url for url in asked if "fprime.channel" in url] and not problems, (asked, problems)
        page.close()
    finally:
        gds.stop()


def test_a_dictionary_the_gds_loads_is_shown_whatever_it_leaves_out(browser, groundkit_bin, dictionary_kept, tmp_path):
    """The loader reads the first packet set, takes an annotation that is no text as none and does not read the
    metadata: the page shows a dictionary that has them otherwise."""
    with open(dictionary_kept) as file:
        dictionary = json.load(file)
    dictionary["metadata"]["libraryVersions"] = "lib-1.2"
    dictionary["commands"][0]["annotation"] = 5
    dictionary["telemetryPacketSets"] = [{"name": "First"}, {"name": "Second", "members": [{"name": "P", "id": 1, "group": 1}]}]
    (tmp_path / "dictionary.json").write_text(json.dumps(dictionary))
    gds = Gds(groundkit_bin, tmp_path, dictionary=tmp_path / "dictionary.json")
    try:
        problems = []
        page = open_page(browser, gds.url, problems)
        show(page, "dictionary")
        expect(page.locator("#dictionary-version")).to_contain_text("lib-1.2")
        first = dictionary["commands"][0]["name"]
        expect(page.locator("#dictionary-table tbody tr").first).to_be_visible()
        assert [r["description"] for r in rows(page, "#dictionary-table") if r["name"] == first] == [""]
        page.click("dictionary-tab button[data-section=packets]")
        expect(page.locator("#dictionary-table tbody tr")).to_have_count(1)
        assert rows(page, "#dictionary-table") == [{"set": "Second", "id": "1", "name": "P", "group": "1", "channels": ""}]
        show(page, "channels")
        expect(page.locator(ELEMENTS["channels"])).to_be_visible()
        assert not problems, problems
        page.context.close()
    finally:
        gds.stop()


def test_a_page_whose_streams_the_gds_refuses_says_so_until_it_has_them(browser, groundkit_bin, dictionary_kept, tmp_path):
    """The GDS serves 128 record streams at once: a page that is refused one says so, and no longer once it has it."""
    gds = Gds(groundkit_bin, tmp_path, "--framing", "fprime", dictionary=dictionary_kept)
    try:
        holder = browser.new_page()
        holder.goto(gds.url)
        holder.wait_for_selector("body[data-ready=true]")
        holder.evaluate("""() => Promise.all(Array.from({ length: 128 }, () => new Promise((settled) => {
            const socket = new WebSocket(`ws://${location.host}/api/v1/stream`);
            (window.held = window.held || []).push(socket);
            socket.onopen = socket.onerror = settled; })))""")
        page = browser.new_page()
        page.goto(gds.url)
        expect(page.locator("#streams-refused")).to_be_visible(timeout=20000)
        expect(page.locator("#gds-state")).to_contain_text("running")
        assert gds.client.status()["counters"]["streams_refused"] >= 1
        holder.close()
        expect(page.locator("#streams-refused")).to_be_hidden(timeout=30000)
        page.close()
    finally:
        gds.stop()


def test_a_page_that_cannot_read_the_list_of_tabs_says_so(browser, gds):
    """The request of `/ui/tabs` is lost: the page has no tab to show, and an error panel with the cause in their place."""
    page = browser.new_page()
    try:
        page.route("**/ui/tabs", lambda route: route.abort())
        page.goto(gds.url)
        expect(page.locator("#tab .error-panel")).to_contain_text("/ui/tabs")
        expect(page.locator("#tab .error-panel pre")).to_contain_text("Failed to fetch")
        assert page.locator("#tabs button").count() == 0
        expect(page.locator("#gds-state .badge")).to_have_text("running")  # the header is still that of the GDS
        expect(page.locator("#counters [data-counter=GDS_Errors]")).to_have_text("GDS Errors: 0")  # reported once, in the panel
    finally:
        page.close()


def test_the_problems_of_advanced_are_limited_as_the_events_are(page, gds):
    """Events, the command history and a chart keep 200,000 rows in the page. The problems had no limit: a
    page left open on a link that carries noise kept every one of them."""
    keep = 200000
    known = gds.client.status()["counters"].get("kind.gds.unknown_packet", 0)
    gds.link.sendall(b"".join(frame(struct.pack(">HI", 99, n)) for n in range(keep + 500)))
    wait_for("the problems", lambda: gds.client.status()["counters"].get("kind.gds.unknown_packet", 0) == known + keep + 500, 120)
    newest = gds.client.status()["cursor"]
    page.reload()
    page.wait_for_selector("body[data-ready=true]")
    show(page, "advanced")
    page.wait_for_function(f"() => (document.querySelector('advanced-tab').problems.at(-1) || {{}}).seq === '{newest}'", timeout=120000)
    assert page.evaluate("document.querySelector('advanced-tab').problems.length") == keep


def test_the_logs_tab_reads_its_list_again_when_the_first_request_fails(browser, gds):
    """The first request of the list of logs is lost: the tab says so, then has the list and the lines a second later."""
    page = open_page(browser, gds.url, [])
    try:
        asked = []
        page.route("**/api/v1/logs", lambda route: (asked.append(route), route.abort() if len(asked) == 1 else route.continue_()))
        show(page, "logs")
        expect(page.locator("logs-tab [role=alert]")).to_have_text("Failed to fetch")
        expect(page.locator("#logs-select option")).not_to_have_count(0)
        page.wait_for_selector("logs-tab[data-loaded=gds]")
        expect(page.locator("logs-tab [role=alert]")).to_be_empty()
    finally:
        page.context.close()


def test_a_log_chosen_is_read_while_a_request_of_the_log_left_has_no_answer(page):
    show(page, "logs")
    page.wait_for_selector("logs-tab[data-loaded=gds]")
    held = []
    try:
        with page.expect_request("**/api/v1/logs/gds?*"):
            page.route("**/api/v1/logs/gds?*", held.append)
        page.select_option("#logs-select", "fprime.event")
        expect(page.locator("#logs-position")).to_have_text("19801–20000 of 20000", timeout=60000)
        assert "NoOpReceived" in rows(page, "#logs-text")[-1]["line"]
    finally:
        for route in held:
            route.continue_()


def test_the_header_says_so_when_the_link_goes_down(page, gds):
    """Last in this file: the flight side leaves."""
    gds.link.close()
    expect(page.locator("#link-state .badge")).to_have_text("disconnected", timeout=10000)
    expect(page.locator("#link-state .badge")).to_have_class("badge bad")


def test_clear_all_hides_no_problem_of_the_next_gds_at_that_address(browser, groundkit_bin, dictionary_kept, tmp_path):
    """Each run has its own database by default, so the run of the next GDS is run 1 again, numbered from 1:
    what was cleared in the first hid the problems of the second."""
    def unknown_packets(count):
        with socket.create_connection(("127.0.0.1", gds.link_port)) as link:
            link.sendall(b"".join(frame(struct.pack(">HI", 99, n)) for n in range(count)))
            wait_for("the problems", lambda: len(gds.records("gds.unknown_packet")) == count)

    def advanced():
        page = context.new_page()
        page.goto(gds.url)
        page.wait_for_selector("body[data-ready=true]")
        show(page, "advanced")
        page.wait_for_selector("#advanced-kinds tbody tr")
        return page

    context = browser.new_context()  # one browser: the pages share what it keeps
    gds = Gds(groundkit_bin, tmp_path, "--framing", "fprime", dictionary=dictionary_kept)
    try:
        unknown_packets(40)
        page = advanced()
        expect(page.locator("#advanced-problems tbody tr")).to_have_count(40)
        page.click("#problems-clear")
        expect(page.locator("#advanced-problems tbody tr")).to_have_count(0)
        page.close()
        gds.stop()
        gds.start()
        assert gds.client.status()["run"] == 1
        unknown_packets(3)
        page = advanced()
        expect(page.locator("#advanced-problems tbody tr")).to_have_count(3)
        page.click("#problems-clear")
        page.close()
        page = advanced()  # what is cleared in this run stays cleared
        expect(page.locator("#advanced-problems tbody tr")).to_have_count(0)
    finally:
        gds.stop()
        context.close()
