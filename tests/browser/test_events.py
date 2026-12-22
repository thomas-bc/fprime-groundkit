"""The Events tab against Ref: what arrives, the filters, pause, and the columns."""
import re

from playwright.sync_api import expect

from lib.gds import EVENT
from pages import NO_OP, NO_OP_STRING, choose, events_named, rows, run, show, sort_and_hide_columns


def test_a_command_sent_from_the_page_shows_its_events_in_the_severity_colour(page):
    show(page, "commands")
    choose(page, NO_OP)
    page.click("#command-send")
    expect(page.locator("#command-message")).to_contain_text("CMD_NO_OP sent")
    show(page, "events")
    page.wait_for_function("""() => ['NoOpReceived', 'OpCodeCompleted'].every((name) =>
        [...document.querySelectorAll('#events-table td[data-col=name]')].some((cell) => cell.textContent.endsWith(name)))""")
    received = events_named(page, "NoOpReceived")[-1]
    assert received["text"] == "Received a NO-OP command" and received["severity"] == "ACTIVITY_HI", received
    colour = page.eval_on_selector("#events-table tr.sev-ACTIVITY_HI", "(row) => getComputedStyle(row).backgroundColor")
    assert colour == "rgb(128, 177, 211)", colour


def test_each_event_is_shown_once_as_the_record_api_has_it(page, gds):
    run(gds, NO_OP)
    show(page, "events")
    api = [r["seq"] for r in gds.records(EVENT)]
    page.wait_for_function(f"() => document.querySelectorAll('#events-table tbody tr').length === {len(api)}")
    shown = page.eval_on_selector_all("#events-table tbody tr", "all => all.map((row) => row.dataset.row)")
    assert sorted(shown, key=int) == api, "the Events tab repeats or misses a record"


def test_the_events_of_the_run_are_read_once_for_the_header_and_the_tab(page, gds):
    """The header counts severities and the tab lists events: one reading of the history and one stream for both."""
    run(gds, NO_OP)
    asked, streams = [], []
    page.on("request", lambda request: asked.append(request.url.split("/api/v1/")[-1]))
    page.on("websocket", lambda socket: streams.append(socket.url.split("/api/v1/")[-1]))
    page.reload()
    page.wait_for_selector("body[data-ready=true]")
    show(page, "events")
    api = gds.records(EVENT)
    page.wait_for_selector("events-tab[data-history=loaded]")
    page.wait_for_function(f"() => document.querySelectorAll('#events-table tbody tr').length >= {len(api)}")
    severities = [r["body"]["severity"] for r in api]
    counted = page.locator("#counters span").all_text_contents()
    assert counted[:2] == [f"WARNING HI: {severities.count('WARNING_HI')}", f"FATAL: {severities.count('FATAL')}"]
    history = [url for url in asked if url.startswith("records?kind=fprime.event&after_seq=0&")]
    assert len(history) == 1, f"the first page of the events was asked {len(history)} times: {asked}"
    replayed = [url for url in streams if url.startswith("stream?kind=fprime.event&after_seq=")]
    assert len(replayed) == 1, f"{len(replayed)} streams carry the events: {streams}"


def test_pause_holds_the_table_resume_shows_what_arrived_and_the_filter_narrows_it(page, gds):
    run(gds, NO_OP_STRING, "held")
    show(page, "events")
    api = [r["seq"] for r in gds.records(EVENT)]
    page.wait_for_function(f"() => document.querySelectorAll('#events-table tbody tr').length === {len(api)}")
    page.click("#events-follow")
    gds.send(NO_OP)
    # The page has them and says so on the button; the table held shows none of them.
    expect(page.locator("#events-follow")).to_have_text(re.compile(r"Follow latest \(([2-9]|\d\d+) new\)"))
    assert page.locator("#events-table tbody tr").count() == len(api)
    page.click("#events-follow")
    page.wait_for_function(f"() => document.querySelectorAll('#events-table tbody tr').length >= {len(api) + 2}")
    page.fill("#events-filter", "NoOpStringReceived")
    page.wait_for_function("""() => [...document.querySelectorAll('#events-table td[data-col=name]')]
        .every((cell) => cell.textContent.endsWith('NoOpStringReceived'))""")
    assert {r["name"].split(".")[-1] for r in rows(page, "#events-table")} == {"NoOpStringReceived"}
    page.fill("#events-filter", "")


def test_a_severity_box_and_the_component_list_keep_their_events(page, gds):
    run(gds, NO_OP)
    show(page, "events")
    page.wait_for_function("""() => ['NoOpReceived', 'OpCodeCompleted'].every((name) =>
        [...document.querySelectorAll('#events-table td[data-col=name]')].some((cell) => cell.textContent.endsWith(name)))""")
    severities = lambda: {r["severity"] for r in rows(page, "#events-table")}
    assert {"COMMAND", "ACTIVITY_HI"} <= severities()
    page.uncheck("input[data-severity=COMMAND]")
    expect(page.locator("#events-table tr.sev-COMMAND")).to_have_count(0)
    assert "COMMAND" not in severities() and "ACTIVITY_HI" in severities()
    expect(page.locator("#events-count")).to_contain_text("filtered from")
    page.check("input[data-severity=COMMAND]")
    page.select_option("#events-component", "CdhCore.cmdDisp")
    page.wait_for_function("""() => [...document.querySelectorAll('#events-table td[data-col=name]')]
        .every((cell) => cell.textContent.startsWith('CdhCore.cmdDisp.'))""")
    names = [r["name"] for r in rows(page, "#events-table")]
    assert names and all(name.startswith("CdhCore.cmdDisp.") for name in names), names
    page.select_option("#events-component", "")


def test_each_column_sorts_by_a_click_on_its_header_and_is_hidden_by_its_box(page, gds):
    run(gds, NO_OP)
    show(page, "events")
    page.wait_for_selector("#events-table tbody tr")
    # Held, so that the rows do not change while they are compared.
    page.click("#events-follow")
    sort_and_hide_columns(page, "events", "events-table", ["time", "ground", "id", "name", "severity", "text"], live=False)
    page.click("#events-follow")
