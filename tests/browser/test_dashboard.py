"""The Dashboard tab against Ref: the widgets of a definition file, live, and the file last loaded."""
import base64
import json
import re
import struct
from pathlib import Path

import pytest
from playwright.sync_api import expect

from lib.gds import CHANNEL, COMMAND
from lib.process import wait_for
from pages import COUNTER, HTML, NO_OP, NO_OP_STRING, refuse_once, run, settled, show

DASHBOARD = Path(__file__).resolve().parents[2] / "examples" / "ref-dashboard.json"


@pytest.fixture
def tab(page):
    show(page, "dashboard")
    return page.locator("dashboard-tab")


def load(tab, name, text):
    tab.locator("#dashboard-file").set_input_files({"name": name, "mimeType": "application/json", "buffer": text.encode()})


def value(tab, name):
    """The cell of a channels widget that shows the value of a channel."""
    return tab.locator(f"gk-widget-channels tr[data-channel='{name}'] td").nth(2)


def test_a_file_that_is_not_a_definition_is_refused_with_the_reason(tab):
    expect(tab.locator("#dashboard-name")).to_contain_text("No dashboard loaded")
    assert not tab.locator("#dashboard-save").is_enabled()
    for text, said in (("{", "wrong.json was not loaded: the file is not JSON"),
                       ('{"widgets": 3}', 'wrong.json was not loaded: the file must hold an object with a list "widgets"')):
        load(tab, "wrong.json", text)
        expect(tab.locator("#dashboard-error")).to_contain_text(said)
        assert tab.locator("#dashboard-widgets").count() == 0


def nested(levels):
    """A definition whose widgets are `levels` deep: boxes around one text."""
    widget = {"type": "text", "text": "leaf"}
    for _ in range(levels - 1):
        widget = {"type": "box", "widgets": [widget]}
    return json.dumps({"widgets": [widget]})


def test_widgets_nested_too_deep_are_refused_and_the_dashboard_shown_stays(page, tab):
    load(tab, "deep.json", nested(32))
    expect(tab.locator("#dashboard-name")).to_have_text("deep.json")
    assert tab.locator("#dashboard-widgets gk-widget-text").inner_text() == "leaf"
    # Deeper than that crashed the browser, and again at every visit: the file was kept before it was drawn.
    for text in (nested(33), nested(1000),
                 json.dumps({"widgets": [{"type": "tabs", "tabs": [{"widgets": json.loads(nested(32))["widgets"]}]}]})):
        load(tab, "deeper.json", text)
        expect(tab.locator("#dashboard-error")).to_have_text("deeper.json was not loaded: the file nests widgets more than 32 deep")
        expect(tab.locator("#dashboard-name")).to_have_text("deep.json")
    page.wait_for_function("JSON.parse(localStorage.getItem('gk.dashboard.definition')).name === 'deep.json'")


def test_the_ref_example_shows_live_values_events_commands_tabs_and_charts(page, tab, gds):
    """The example for Ref, as committed. Text of the flight side is shown as text."""
    settled(gds)
    tab.locator("#dashboard-file").set_input_files(DASHBOARD)
    expect(tab.locator("#dashboard-title")).to_have_text("Ref overview")
    expect(tab.locator("#dashboard-name")).to_have_text("ref-dashboard.json")
    assert tab.locator("#dashboard-error").count() == 0 and tab.locator(".widget-problem").count() == 0
    expect(value(tab, COUNTER)).to_have_text(re.compile(r"^\d+$"))
    count = int(value(tab, COUNTER).inner_text())
    # As every command of the page, with the deadline of the wait of the page.
    with page.expect_request(lambda request: request.method == "POST" and "/api/v1/commands" in request.url) as sent:
        tab.locator("gk-widget-command button", has_text="No-op").first.click()
    assert sent.value.url.endswith("/api/v1/commands?deadline=5")
    # The counter is telemetry, a second behind the commands: it may still rise for the marker command.
    wait_for("the command counter to rise", lambda: int(value(tab, COUNTER).inner_text()) > count)
    expect(tab.locator("gk-widget-command", has_text="No-op").first.locator("[role=status]")).to_contain_text("sent")
    events = tab.locator("gk-widget-events").first.locator("tbody tr")
    expect(events.first).to_contain_text("OpCodeCompleted")
    # A command form: one input per argument; a command with its arguments in the file.
    form = tab.locator("gk-widget-command", has=page.locator(f"button[title='{NO_OP_STRING}']"))
    form.locator("input[data-arg=arg1]").fill(HTML)
    form.locator("button").click()
    expect(events.filter(has_text="NoOpStringReceived").first).to_contain_text(HTML)
    assert page.evaluate("() => window.injected") is None and tab.locator("gk-widget-events img").count() == 0
    tab.locator("gk-widget-command button", has_text="1 Hz sine").click()
    expect(events.filter(has_text="SettingsChanged").first).to_contain_text("SINE")
    assert len(events.all()) <= 8
    # Tabs: one list of widgets at a time; a chart of the third tab starts with the stored samples of its window.
    assert tab.locator("gk-widget-chart canvas").count() == 0
    tab.locator("gk-widget-tabs [role=tab]", has_text="Warnings").click()
    expect(tab.locator("gk-widget-events").first).to_be_hidden()
    expect(tab.locator("gk-widget-events").nth(1)).to_contain_text("Warnings and fatal events")
    tab.locator("gk-widget-tabs [role=tab]", has_text="Charts").click()
    canvas = tab.locator("gk-widget-chart canvas")
    expect(canvas).to_have_count(2)
    expect(tab.locator("gk-widget-chart .widget-title")).to_have_text(["Ref.SG1.Output", "Commands dispatched"])
    counted = [float(r["body"]["value"]) for r in gds.records(CHANNEL) if r["body"]["name"] == COUNTER]
    plotted = lambda: page.evaluate('() => Chart.getChart(document.querySelectorAll("gk-widget-chart canvas")[1]).data.datasets[0].data.map((p) => p.y)')  # noqa: E731
    wait_for("the stored samples in the chart of the dashboard", lambda: counted[-1] in plotted())
    assert plotted() == counted[-len(plotted()):], (plotted(), counted)
    gds.send(NO_OP)
    wait_for("a sample that arrived in the chart of the dashboard", lambda: len(plotted()) > 1 and plotted()[-1] > counted[-1])
    assert sorted(set(plotted())) == plotted(), plotted()
    page.screenshot(path=f"{gds.out}/dashboard-charts.png")
    # A flight clock that is not the one of this computer (here far ahead of it), 200 s of it at 1 Hz and then more samples than a chart holds
    # in the second after: the window is the minute before the newest sample, the count is bounded.
    kept = page.evaluate("""(name) => {
        const widget = document.querySelectorAll("gk-widget-chart")[1];
        const sample = (n, seconds) => ({ flight_time: { seconds: 4000000000 + seconds, microseconds: n % 1000000 }, body: { name, value: n } });
        const counts = [];
        widget.accept(Array.from({ length: 200 }, (_, n) => sample(n, n)));
        widget.draw();
        counts.push(Number(widget.querySelector("canvas").dataset.points));
        widget.accept(Array.from({ length: 200100 }, (_, n) => sample(n, 200)));
        widget.draw();
        counts.push(Number(widget.querySelector("canvas").dataset.points));
        return counts; }""", COUNTER)
    assert kept == [60, 200000], kept
    # A flight clock that steps back by more than the window (flight software started again with an earlier
    # time): the chart held the samples of before, which are after the new ones, and drew nothing of these.
    values = page.evaluate("""(name) => {
        const widget = document.querySelectorAll("gk-widget-chart")[1];
        const sample = (n) => ({ flight_time: { seconds: 3999990000 + n, microseconds: 0 }, body: { name, value: n } });
        widget.accept(Array.from({ length: 5 }, (_, n) => sample(n)));
        widget.draw();
        const canvas = widget.querySelector("canvas");
        return [Number(canvas.dataset.points), Chart.getChart(canvas).data.datasets[0].data.map((p) => p.y)]; }""", COUNTER)
    assert values == [5, [0, 1, 2, 3, 4]], values


def test_a_chart_widget_without_history_plots_the_samples_that_arrive(page, tab, gds):
    counted = lambda: [r["body"]["value"] for r in gds.records(CHANNEL) if r["body"]["name"] == COUNTER]  # noqa: E731
    stored = len(counted())
    run(gds, NO_OP)
    wait_for("the sample of the counter for that command stored", lambda: len(counted()) > stored)
    before = max(counted())
    with page.expect_websocket(lambda stream: "/api/v1/stream" in stream.url):
        load(tab, "live.json", json.dumps({"widgets": [{"type": "chart", "channel": COUNTER, "history": False}]}))
    canvas = tab.locator("gk-widget-chart canvas")
    gds.send(NO_OP)
    wait_for("a point in the chart of the dashboard", lambda: int(canvas.get_attribute("data-points")))
    # The stored samples have not joined it: the counter only grows.
    values = page.evaluate('() => Chart.getChart(document.querySelector("gk-widget-chart canvas")).data.datasets[0].data.map((p) => p.y)')
    assert min(values) > before, (values, before)


def test_a_chart_widget_shown_again_while_its_stored_samples_are_read_holds_each_once(page, tab, gds):
    run(gds, NO_OP)
    held, read, streams = [], [], []
    page.route("**/api/v1/records?*from=*", lambda route: route.continue_() if held else held.append(route))
    page.on("response", lambda response: "from=" in response.url and read.append(response))
    page.on("websocket", lambda stream: "/api/v1/stream" in stream.url and streams.append(stream))
    load(tab, "counter.json", json.dumps({"widgets": [{"type": "chart", "channel": COUNTER, "window": 86400}]}))
    # The page is asked something each time: what the browser did is seen while it is listened to.
    wait_for("the request for the stored samples", lambda: page.evaluate("1") and held)
    page.evaluate('() => { const widget = document.querySelector("gk-widget-chart"); widget.parentNode.append(widget); }')
    held[0].continue_()
    wait_for("the stored samples read for the widget removed and for the one shown", lambda: page.evaluate("1") and len(read) == 2)
    run(gds, NO_OP)
    counted = [float(r["body"]["value"]) for r in gds.records(CHANNEL) if r["body"]["name"] == COUNTER]
    plotted = lambda: page.evaluate('() => Chart.getChart(document.querySelector("gk-widget-chart canvas")).data.datasets[0].data.map((p) => p.y)')  # noqa: E731
    wait_for("the samples in the chart of the dashboard", lambda: plotted() == counted)
    # The widget removed follows nothing: one stream was opened, for the one shown.
    assert len(streams) == 1, [stream.url for stream in streams]


def test_a_chart_widget_whose_stored_samples_cannot_be_read_says_so_and_plots_those_that_arrive(page, tab, gds):
    run(gds, NO_OP)
    refuse_once(page, "**/api/v1/records?*from=*")
    with page.expect_websocket(lambda stream: "/api/v1/stream" in stream.url):
        load(tab, "counter.json", json.dumps({"widgets": [{"type": "chart", "channel": COUNTER}]}))
    expect(tab.locator("gk-widget-chart .note")).to_contain_text("The stored samples could not be read (try later)")
    canvas = tab.locator("gk-widget-chart canvas")
    assert canvas.get_attribute("data-points") == "0"
    gds.send(NO_OP)
    wait_for("a point in the chart of the dashboard", lambda: int(canvas.get_attribute("data-points")))


def test_a_channels_widget_whose_read_of_the_latest_values_failed_says_so_and_shows_later_samples(page, tab, gds):
    refuse_once(page, "**/api/v1/records/latest?*")
    load(tab, "counter.json", json.dumps({"widgets": [{"type": "channels", "channels": [COUNTER]}]}))
    expect(tab.locator("gk-widget-channels [role=alert]")).to_contain_text("The latest values could not be read (try later)")
    run(gds, NO_OP)
    expect(value(tab, COUNTER)).to_have_text(re.compile(r"^\d+$"))


def test_a_number_of_args_that_would_be_sent_as_another_value_is_refused(page, tab, gds):
    """A JSON number is a double in the page: 9007199254740993 was sent as ...992, and -0.0 as 0.0."""
    def button(args):
        return {"type": "command", "command": "Ref.SG1.Settings", "label": "set", "args": args}
    before = len(gds.records(COMMAND))
    exact = '"args" of the command Ref.SG1.Settings: '
    whole = exact + "the whole number 9007199254740992 is beyond 2^53"
    zero = exact + "-0 loses its sign"
    for text, said in (
            ('{"widgets": [{"type": "command", "command": "Ref.SG1.Settings", "args": [9007199254740993, 1, 0, "SINE"]}]}', whole),
            (json.dumps({"widgets": [button([1, -0.0, 0, "SINE"])]}), zero),
            (json.dumps({"widgets": [{"type": "box", "widgets": [{"type": "tabs", "tabs": [
                {"title": "a", "widgets": [button([1, [{"x": -0.0}], 0, "SINE"])]}]}]}]}), zero)):
        load(tab, "wrong.json", text)
        expect(tab.locator("#dashboard-error")).to_contain_text("wrong.json was not loaded: " + said)
        expect(tab.locator("#dashboard-error")).to_contain_text("write it as text")
        assert tab.locator("#dashboard-widgets").count() == 0
    # A definition kept by an earlier version of the page is read by the same check.
    page.evaluate("(text) => localStorage.setItem('gk.dashboard.definition', JSON.stringify({name: 'kept.json', text}))",
                  json.dumps({"widgets": [button([1, -0.0, 0, "SINE"])]}))
    page.reload()
    show(page, "dashboard")
    expect(tab.locator("#dashboard-error")).to_contain_text("kept.json was not loaded: " + zero)
    assert tab.locator("#dashboard-widgets").count() == 0
    assert len(gds.records(COMMAND)) == before
    # As text they are sent as written, and numbers a double holds are taken as before.
    load(tab, "right.json", json.dumps({"widgets": [button(["4294967295", "-0.0", 1.5, "SINE"])]}))
    tab.locator("gk-widget-command button").click()
    expect(tab.locator("gk-widget-command [role=status]")).to_contain_text("sent (record")
    # The page has the answer of the send before the record is stored.
    sent = wait_for("the command stored", lambda: gds.records(COMMAND)[before:])[0]
    assert base64.b64decode(sent["raw"]).endswith(struct.pack(">IffI", 4294967295, -0.0, 1.5, 2)), sent


def test_the_dashboard_last_loaded_is_there_in_a_new_page_and_saves_as_the_file(page, tab):
    tab.locator("#dashboard-file").set_input_files(DASHBOARD)
    expect(tab.locator("#dashboard-title")).to_have_text("Ref overview")
    with page.context.expect_page() as opened:
        page.click("#new-window")
    again = opened.value
    expect(again.locator("#dashboard-title")).to_have_text("Ref overview")
    expect(again.locator(f"gk-widget-channels tr[data-channel='{COUNTER}'] td").nth(2)).to_have_text(re.compile(r"^\d+$"))
    with again.expect_download() as download:
        again.locator("#dashboard-save").click()
    assert download.value.suggested_filename == "ref-dashboard.json"
    assert open(download.value.path()).read() == DASHBOARD.read_text()
    again.close()


def test_a_command_form_sends_an_array_and_a_structure_argument_typed_as_json(tab):
    """The input of such an argument says how to type it; the same value in the Command String syntax is refused."""
    load(tab, "aggregates.json", json.dumps({"widgets": [
        {"type": "command", "command": "Ref.typeDemo.CHOICES"}, {"type": "command", "command": "Ref.typeDemo.CHOICE_PAIR"}]}))
    for name, said, typed in (("Ref.typeDemo.CHOICES", "Ref.ManyChoices, as JSON", '["ONE", "TWO"]'),
                              ("Ref.typeDemo.CHOICE_PAIR", "Ref.ChoicePair, as JSON", '{"firstChoice": "ONE", "secondChoice": "TWO"}')):
        form = tab.locator("gk-widget-command", has=tab.page.locator(f"button[title='{name}']"))
        expect(form.locator("input[data-arg]")).to_have_attribute("placeholder", said)
        form.locator("input[data-arg]").fill(typed)
        form.locator("button").click()
        expect(form.locator("[role=status]")).to_have_text(re.compile(r"^sent \(record \d+\)$"))
    form.locator("input[data-arg]").fill("{firstChoice: ONE, secondChoice: TWO}")
    form.locator("button").click()
    expect(form.locator("[role=status]")).to_contain_text("not sent: argument choices")


def test_a_command_form_sends_an_empty_string(tab):
    """As Commanding does: the input of a string argument may stay empty; the one of a number may not."""
    load(tab, "strings.json", json.dumps({"widgets": [
        {"type": "command", "command": NO_OP_STRING}, {"type": "command", "command": "DataProducts.dpWriter.SET_PROC_OVERRIDE_MASK"}]}))
    form = tab.locator("gk-widget-command", has=tab.page.locator(f"button[title='{NO_OP_STRING}']"))
    with tab.page.expect_request(lambda request: request.method == "POST" and "/api/v1/commands" in request.url) as sent:
        form.locator("button").click()
    assert sent.value.post_data_json == {"name": NO_OP_STRING, "args": [""]}
    expect(form.locator("[role=status]")).to_have_text(re.compile(r"^sent \(record \d+\)$"))
    number = tab.locator("gk-widget-command", has=tab.page.locator("button[title='DataProducts.dpWriter.SET_PROC_OVERRIDE_MASK']"))
    assert number.locator("input[data-arg]").evaluate("(input) => input.required && !input.form.checkValidity()")


def test_a_kept_dashboard_that_is_not_one_is_forgotten_without_a_message(page, tab):
    """What another version or a hand wrote under the name of the dashboard kept: it was reported at every
    visit as a file named `undefined` that was not loaded."""
    for kept in ("7", "[]", '"x"', '{"name": {"a": 1}, "text": "{}"}', '{"name": "d.json"}'):
        page.evaluate("(kept) => localStorage.setItem('gk.dashboard.definition', kept)", kept)
        page.reload()
        page.wait_for_selector("body[data-ready=true]")
        show(page, "dashboard")
        expect(tab.locator("#dashboard-name")).to_contain_text("No dashboard loaded")
        expect(tab.locator("#dashboard-error")).to_have_count(0)
        assert page.evaluate("() => localStorage.getItem('gk.dashboard.definition')") == "null", kept


def test_markup_is_text_and_what_a_definition_names_wrongly_gets_a_box_that_says_so(page, tab):
    """A type no plugin provides and a name the dictionary does not have; the widgets beside them work.
    Close forgets the dashboard."""
    load(tab, "odd.json", json.dumps({"title": HTML, "widgets": [
        {"type": "text", "text": HTML}, {"type": "box", "title": HTML, "widgets": [{"type": "link-state"}, {"type": "script"}]},
        {"type": "command", "command": "Not.a.COMMAND"}, {"type": "chart", "channel": "Ref.typeDemo.ChoiceCh"},
        {"type": "channels", "channels": ["Not.a.Channel", COUNTER]}, "text", {"widgets": []}]}))
    expect(tab.locator("#dashboard-title")).to_have_text(HTML)
    expect(tab.locator("gk-widget-text")).to_have_text(HTML)
    assert tab.locator("#dashboard-widgets img, #dashboard-widgets b, #dashboard-title img").count() == 0
    assert page.evaluate("() => window.injected") is None
    expect(tab.locator(".widget-problem")).to_have_text([
        'Unknown widget type "link-state": no plugin of this GDS provides it.',
        'Unknown widget type "script": no plugin of this GDS provides it.',
        'No such command in the dictionary: "Not.a.COMMAND"',
        'No such numeric channel in the dictionary: "Ref.typeDemo.ChoiceCh"',
        'A widget needs a "type": "text"', 'A widget needs a "type": {"widgets":[]}'])
    expect(value(tab, "Not.a.Channel")).to_have_text("no such channel in the dictionary")
    expect(value(tab, COUNTER)).to_have_text(re.compile(r"^\d+$"))
    tab.locator("#dashboard-close").click()
    expect(tab.locator("#dashboard-name")).to_contain_text("No dashboard loaded")
    expect(tab.locator("#dashboard-widgets")).to_have_count(0)
    page.reload()
    page.wait_for_selector("body[data-ready=true]")
    show(page, "dashboard")
    expect(page.locator("#dashboard-name")).to_contain_text("No dashboard loaded")
    tab.locator("#dashboard-file").set_input_files(DASHBOARD)
    expect(tab.locator("#dashboard-title")).to_have_text("Ref overview")


def test_a_dashboard_too_large_for_the_browser_to_keep_is_shown_and_says_so(page, tab):
    """It was shown and, with no message, not there at the next visit."""
    load(tab, "large.json", json.dumps({"widgets": [{"type": "text", "text": "leaf" + " " * 6_000_000}]}))
    expect(tab.locator("#dashboard-name")).to_have_text("large.json")
    expect(tab.locator("#dashboard-error")).to_have_text(
        "large.json is shown, but the browser could not keep it (too large, or private mode): load it again at the next visit", timeout=15000)
    assert tab.locator("#dashboard-widgets gk-widget-text").inner_text().strip() == "leaf"
