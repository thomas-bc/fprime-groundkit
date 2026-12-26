"""The Charts tab against Ref: what it offers, a channel plotted from what is stored and as it arrives, the
views, export and Load. The last tests have no Ref: the check is the flight side of the link, with its own clock.
"""
import json
import socket
import struct
import zlib
from datetime import datetime

import pytest
from playwright.sync_api import expect

from lib.gds import CHANNEL, Gds
from lib.process import steady, wait_for
from pages import COUNTER, NO_OP, array_channel, open_page, refuse_once, show

# The number of pixels of the first chart that are drawn.
DRAWN = """() => { const c = document.querySelector("charts-tab canvas");
    const d = c.getContext("2d").getImageData(0, 0, c.width, c.height).data;
    let n = 0; for (let i = 3; i < d.length; i += 4) if (d[i]) n += 1; return n; }"""


@pytest.fixture
def charts(page):
    show(page, "charts")
    return page.locator("charts-tab")


def samples(gds, name):
    return [r for r in gds.records(CHANNEL) if r["body"]["name"] == name]


def points(canvas):
    return int(canvas.get_attribute("data-points") or 0)


def alone(page, charts):
    """The canvas of a chart of the counter that gets the samples a test gives it alone: no stored one, and none
    of the flight software, which would be of the present."""
    charts.locator(".chart-history").first.uncheck()
    charts.locator(".chart-channel").first.select_option(COUNTER)
    expect(charts.locator("canvas")).to_have_count(1)
    page.evaluate('async () => { const tab = document.querySelector("charts-tab"); await tab.listening; tab.stop(); tab.stop = () => {}; }')
    return charts.locator("canvas")


def test_the_numeric_channels_are_offered_in_identifier_order_and_array_elements_by_index(charts, gds):
    offered = charts.locator(".chart-channel").first.locator("option").all_text_contents()[1:]
    channels = sorted(gds.client.dictionary()["telemetryChannels"], key=lambda c: c["id"])
    owner = lambda entry: max((c for c in channels if entry == c["name"] or entry.startswith(c["name"] + ".")),  # noqa: E731
                              key=lambda c: len(c["name"]))["id"]
    identifiers = [owner(entry) for entry in offered]
    assert identifiers == sorted(identifiers), offered[:5]
    numbers = {c["name"] for c in channels if c["type"]["kind"] in ("integer", "float")}
    _, array = array_channel(gds)
    assert numbers | {f"{array}.0", f"{array}.1"} <= set(offered), (numbers | {f"{array}.0", f"{array}.1"}) - set(offered)
    # Text, enumerations and booleans have no entry.
    others = {c["name"] for c in channels if c["type"]["kind"] == "string"}
    assert others and not others & set(offered)


def test_a_chart_starts_with_the_stored_samples_or_without_them_and_changes_size(page, charts, gds):
    # The counter has samples before the chart.
    gds.send(NO_OP)
    before = wait_for("a sample of the counter", lambda: samples(gds, COUNTER))
    history = charts.locator(".chart-history").first
    expect(history).to_be_checked()
    charts.locator(".chart-channel").first.select_option(COUNTER)
    canvas = charts.locator("canvas")
    expect(canvas).to_have_count(1)
    # The samples the GDS held when the channel was chosen are drawn, from the first one.
    wait_for("the stored samples in the chart", lambda: points(canvas) >= len(before))
    assert float(canvas.get_attribute("data-first")) == float(before[0]["body"]["value"]), (canvas.get_attribute("data-first"), before[0])
    # Without `History` the chart starts again, empty, and plots what arrives from then on.
    history.uncheck()
    expect(canvas).to_have_attribute("data-points", "0")
    before = samples(gds, COUNTER)
    gds.send(NO_OP)
    wait_for("a point in the chart", lambda: points(canvas))
    after = samples(gds, COUNTER)[len(before):]
    assert float(canvas.get_attribute("data-first")) == float(after[0]["body"]["value"]), (canvas.get_attribute("data-first"), after[0])
    # The range ends at the present of the drawing and holds the minute before it.
    drawn = canvas.evaluate("(canvas) => ({ ...canvas.dataset })")
    assert float(drawn["to"]) == float(drawn["now"]) and float(drawn["from"]) == float(drawn["now"]) - 60000, drawn
    assert page.evaluate(DRAWN) > 100
    # The chart box changes size when its bottom right corner is dragged, as the Help text says.
    box = canvas.first.bounding_box()
    page.mouse.move(box["x"] + box["width"] - 3, box["y"] + box["height"] - 3)
    page.mouse.down()
    page.mouse.move(box["x"] + box["width"] - 103, box["y"] + box["height"] + 77, steps=5)
    page.mouse.up()
    wait_for("the chart drawn in its new size", lambda: (
        abs(canvas.first.bounding_box()["height"] - box["height"] - 80) < 12
        and abs(canvas.first.bounding_box()["width"] - box["width"] + 100) < 12))


def test_the_present_of_a_chart_is_the_one_of_the_gds_not_the_one_of_the_browser(page, charts, gds):
    """With the browser 10 minutes ahead, the minute shown ended 10 minutes after the newest sample: an empty chart."""
    page.evaluate("() => { const real = Date.now.bind(Date); Date.now = () => real() + 600000; }")
    page.wait_for_function("() => Math.abs(window.gk.clock.offset + 600000) < 2000")
    known = len(samples(gds, COUNTER))
    charts.locator(".chart-channel").first.select_option(COUNTER)
    canvas = charts.locator("canvas")
    gds.send(NO_OP)
    wait_for("a point in the chart", lambda: points(canvas))
    sample = wait_for("the sample of the counter", lambda: samples(gds, COUNTER)[known:])[-1]
    received = datetime.fromisoformat(sample["ground_time"].replace("Z", "+00:00")).timestamp() * 1000
    drawn = canvas.evaluate("(canvas) => ({ ...canvas.dataset })")
    assert float(drawn["from"]) < received <= float(drawn["to"]) + 2000, (drawn, sample["ground_time"])
    assert 0 <= float(drawn["now"]) + 2000 - received < 10000, (drawn, sample["ground_time"])


def test_a_flight_time_that_is_not_the_time_of_day_is_plotted_up_to_its_newest_sample(page, charts, gds):
    """Flight software without a clock set stamps its samples with the seconds since it started (time base 1):
    by the clock of the GDS they are decades old. The chart then ends at its newest sample, and says so."""
    canvas = alone(page, charts)
    note = charts.locator(".chart-apart")
    expect(note).to_have_count(0)
    accept = """([name, base, seconds]) => {
        const at = seconds === null ? gk.clock.now() / 1000 : seconds < 0 ? gk.clock.now() / 1000 + seconds : seconds;
        document.querySelector("charts-tab").accept({
            kind: "fprime.channel", seq: "1", ground_time: new Date(gk.clock.now()).toISOString(),
            flight_time: { base, context: 0, seconds: Math.floor(at), microseconds: 0 }, body: { name, value: 5 } });
        return { ...document.querySelector("charts-tab canvas").dataset }; }"""
    drawn = page.evaluate(accept, [COUNTER, 1, 100])
    assert drawn["points"] == "1", "the sample was dropped"
    assert (float(drawn["from"]), float(drawn["to"])) == (40000, 100000), drawn
    expect(note).to_contain_text("the chart ends at its newest sample")
    # The axis follows the newest sample, and the data window (an hour) is measured from it.
    drawn = page.evaluate(accept, [COUNTER, 1, 200])
    assert drawn["points"] == "2" and float(drawn["to"]) == 200000, drawn
    drawn = page.evaluate(accept, [COUNTER, 1, 3750])
    assert drawn["points"] == "2" and float(drawn["to"]) == 3750000, drawn
    # Paused, the picture stays where it was; resumed, it ends at the newest sample again.
    pause = charts.locator(".chart-pause").first
    pause.click()
    expect(pause).to_have_text("Resume")
    assert float(page.evaluate(accept, [COUNTER, 1, 3760])["to"]) == 3750000
    pause.click()
    expect(pause).to_have_text("Pause")
    wait_for("the axis at the newest sample", lambda: float(canvas.get_attribute("data-to")) == 3760000)
    # With `Lock Scale`, a chart that ends at the present takes the distance to the present, not the times.
    charts.locator("#chart-add").click()
    charts.locator(".chart-channel").nth(1).select_option(f"{array_channel(gds)[1]}.1")
    expect(canvas).to_have_count(2)
    charts.locator("#chart-lock").click()
    # The clock moves on at each reading here, as it may between the two charts; each chart is moved in turn.
    views = page.evaluate("""() => { const tab = document.querySelector("charts-tab"), clock = gk.clock.now;
        let tick = clock.call(gk.clock);
        gk.clock.now = () => tick++;
        const views = [3760000, 0].flatMap((newest, leader) => {
            const now = newest || tick;
            tab.view(tab.charts[leader], { x: [now - 30000, now - 10000] });
            return [...tab.querySelectorAll("canvas")].map((c) => [c.dataset.from - c.dataset.now, c.dataset.to - c.dataset.now]); });
        gk.clock.now = clock;
        return views; }""")
    assert all(abs(low + 30000) < 1 and abs(high + 10000) < 1 for low, high in views) and len(views) == 4, views
    charts.locator(".chart-reset").first.click()
    charts.locator("#chart-lock").click()
    charts.locator(".chart-remove").nth(1).click()
    expect(canvas).to_have_count(1)
    wait_for("the first chart drawn again, on its first view", lambda: canvas.get_attribute("data-zoomed") == "false")
    # The time of day of a clock that is two hours late is no nearer to the present of the GDS.
    drawn = page.evaluate(accept, [COUNTER, 2, -7200])
    assert drawn["points"] == "1" and float(drawn["to"]) == float(drawn["now"]) < float(page.evaluate("gk.clock.now()")) - 7000000, drawn
    expect(note).to_have_count(1)
    # A sample of the present: the chart ends at the clock of the GDS, as before, and the line leaves.
    drawn = page.evaluate(accept, [COUNTER, 2, None])
    assert drawn["points"] == "1" and abs(float(drawn["to"]) - float(page.evaluate("gk.clock.now()"))) < 10000, drawn
    expect(note).to_have_count(0)


def test_a_flight_clock_that_steps_back_starts_the_series_again(page, charts, gds):
    """Flight software that starts again with an earlier clock: the chart kept the samples of before, which are
    in the future of the new ones, drew them in their place and hid the current ones."""
    canvas = alone(page, charts)
    accept = """([name, seconds, value]) => {
        document.querySelector("charts-tab").accept({
            kind: "fprime.channel", seq: "1", ground_time: new Date(gk.clock.now()).toISOString(),
            flight_time: { base: 1, context: 0, seconds, microseconds: 0 }, body: { name, value } });
        const chart = Chart.getChart(document.querySelector("charts-tab canvas"));
        return { ...document.querySelector("charts-tab canvas").dataset, values: chart.data.datasets[0].data.map((p) => p.y) }; }"""
    for n in range(10):
        drawn = page.evaluate(accept, [COUNTER, 5000 + 60 * n, 460 + n])
    assert drawn["values"] == list(range(460, 470)) and float(drawn["to"]) == 5540000, drawn
    # The clock steps back by more than the axis shows, into the time of the samples above.
    drawn = page.evaluate(accept, [COUNTER, 5010, 0])
    assert drawn["values"] == [0] and float(drawn["to"]) == 5010000, drawn
    drawn = page.evaluate(accept, [COUNTER, 5016, 1])
    assert drawn["values"] == [0, 1] and (float(drawn["from"]), float(drawn["to"])) == (4956000, 5016000), drawn
    # What is exported is what is shown.
    with page.expect_download() as download:
        charts.locator(".chart-export-data").first.click()
    assert [line.split(",")[1] for line in open(download.value.path()).read().splitlines()[1:]] == ["0", "1"]
    # An earlier sample within what the axis shows (two that arrive out of order) joins the others.
    drawn = page.evaluate(accept, [COUNTER, 4990, 2])
    assert drawn["values"] == [0, 1, 2] and float(drawn["to"]) == 5016000, drawn
    # A step forward keeps the samples of before, behind what is shown.
    drawn = page.evaluate(accept, [COUNTER, 6000, 3])
    assert drawn["values"] == [0, 1, 2, 3] and float(drawn["to"]) == 6000000, drawn
    # By the time of arrival nothing steps back: the samples of before stay where they arrived.
    charts.locator(".chart-mode").first.select_option("ert")
    page.evaluate(accept, [COUNTER, 5000, 7])
    drawn = page.evaluate(accept, [COUNTER, 1000, 8])
    assert drawn["values"] == [7, 8], drawn


@pytest.fixture
def two_charts(page, charts, gds):
    """The command counter in the first chart and an element of an array in the second, each with a point."""
    _, array = array_channel(gds)
    known = len(samples(gds, array))
    # Without the stored samples: what these tests measure is of the samples that arrive.
    charts.locator(".chart-history").first.uncheck()
    charts.locator(".chart-channel").first.select_option(COUNTER)
    canvas = charts.locator("canvas")
    gds.send(NO_OP)
    wait_for("a point in the chart", lambda: points(canvas.first))
    charts.locator("#chart-add").click()
    charts.locator(".chart-history").nth(1).uncheck()
    charts.locator(".chart-channel").nth(1).select_option(f"{array}.1")
    expect(canvas).to_have_count(2)
    wait_for("a point of the array element", lambda: points(canvas.nth(1)))
    assert float(canvas.nth(1).get_attribute("data-first")) in [float(r["body"]["value"][1]) for r in samples(gds, array)[known - 1:]]
    return canvas


def test_zoom_pan_reset_lock_scale_pause_and_collapse(page, charts, two_charts):
    """Zoom, pan, Reset Zoom, Lock Scale and collapse of the Python GDS page, each done with the pointer on two charts."""
    canvas = two_charts
    """Zoom, pan, Reset Zoom, Lock Scale and collapse of the Python GDS page, each done with the pointer on two charts."""
    def view(index):
        chart = canvas.nth(index)
        # One drawing, read at once: its range and the present it was drawn for.
        drawn = chart.evaluate("(canvas) => ({ ...canvas.dataset })")
        low, high, bottom, top, now = (float(drawn[name]) for name in ("from", "to", "low", "high", "now"))
        return {"from": low, "to": high, "width": high - low, "height": top - bottom, "low": bottom, "zoomed": drawn["zoomed"],
                "behind": now - high}

    def settled(what, condition):
        wait_for(what, condition)
        return view(0), view(1)

    def at(index, across, down):
        box = canvas.nth(index).bounding_box()
        return box["x"] + box["width"] * across, box["y"] + box["height"] * down

    def wheel(index, across, down, notches):
        page.mouse.move(*at(index, across, down))
        page.keyboard.down("Alt")
        for _ in range(abs(notches)):
            page.mouse.wheel(0, -100 if notches > 0 else 100)
        page.keyboard.up("Alt")

    def drag(index, key, start, end):
        page.mouse.move(*at(index, *start))
        page.keyboard.down(key)
        page.mouse.down()
        page.mouse.move(*at(index, *end), steps=6)
        page.mouse.up()
        page.keyboard.up(key)

    near = lambda value, wanted, part=0.03: abs(value - wanted) <= part * abs(wanted)
    canvas.nth(0).scroll_into_view_if_needed()
    first, second = view(0), view(1)
    assert near(first["width"], 60000) and near(second["width"], 60000) and first["zoomed"] == "false", (first, second)
    # The wheel without ALT changes nothing.
    page.mouse.move(*at(0, 0.5, 0.5))
    page.mouse.wheel(0, -100)
    page.mouse.wheel(0, 100)
    assert view(0)["zoomed"] == "false"

    wheel(0, 0.5, 0.5, 3)
    zoomed, other = settled("the chart zoomed in by ALT and the wheel", lambda: near(view(0)["width"], 60000 * 0.9 ** 3))
    assert near(zoomed["height"], first["height"] * 0.9 ** 3) and zoomed["zoomed"] == "true", (first, zoomed)
    assert near(other["width"], 60000) and other["zoomed"] == "false", f"the other chart changed without Lock Scale: {other}"
    wheel(0, 0.5, 0.5, -3)
    out, _ = settled("the chart zoomed out again by ALT and the wheel", lambda: near(view(0)["width"], 60000 * 0.9 ** 3 * 1.1 ** 3))
    assert near(out["height"], first["height"] * 0.9 ** 3 * 1.1 ** 3), (first, out)
    wheel(0, 0.5, 0.97, 2)  # over the time axis
    axis, _ = settled("the time range alone zoomed over the time axis", lambda: near(view(0)["width"], out["width"] * 0.81))
    assert near(axis["height"], out["height"], 0.001), (out, axis)

    charts.locator(".chart-reset").first.click()
    again, _ = settled("the first view after Reset Zoom", lambda: view(0)["zoomed"] == "false" and near(view(0)["width"], 60000))
    assert near(again["height"], first["height"], 0.001) and again["behind"] == 0, (first, again)

    drag(0, "Shift", (0.4, 0.4), (0.6, 0.6))
    moved, other = settled("the chart panned by SHIFT and a drag", lambda: view(0)["zoomed"] == "true")
    behind = moved["behind"]
    assert near(moved["width"], 60000) and 7000 < behind < 20000, f"a drag over a fifth of the chart moves the time range by {behind} ms"
    assert near(moved["height"], first["height"], 0.001) and moved["low"] > first["low"], (first, moved)
    assert other["zoomed"] == "false", other
    # The panned range scrolls with the clock: a second later it is as far behind the present.
    wait_for("the panned range to move on", lambda: view(0)["to"] >= moved["to"] + 1000)
    assert near(view(0)["behind"], behind, 0.001), "the panned range no longer scrolls with the clock"
    charts.locator(".chart-reset").first.click()
    settled("the first view after Reset Zoom", lambda: view(0)["zoomed"] == "false")

    drag(0, "Alt", (0.3, 0.3), (0.6, 0.7))
    chosen, _ = settled("the chart zoomed into the selection", lambda: view(0)["zoomed"] == "true")
    assert 0.25 * 60000 < chosen["width"] < 0.45 * 60000 and 0.3 * first["height"] < chosen["height"] < 0.65 * first["height"], (first, chosen)
    expect(charts.locator(".chart-selection"), "the selection rectangle stayed").to_have_count(0)
    charts.locator(".chart-reset").first.click()
    settled("the first view after Reset Zoom", lambda: view(0)["zoomed"] == "false")

    lock = charts.locator("#chart-lock")
    assert lock.get_attribute("aria-pressed") == "false"
    lock.click()
    expect(lock).to_have_attribute("aria-pressed", "true")
    wheel(1, 0.5, 0.5, 4)
    one, two = settled("both charts on the time range zoomed in the second", lambda: near(view(1)["width"], 60000 * 0.9 ** 4) and near(view(0)["width"], 60000 * 0.9 ** 4))
    assert abs(one["from"] - two["from"]) < 500 and abs(one["to"] - two["to"]) < 500, (one, two)
    drag(0, "Shift", (0.4, 0.5), (0.6, 0.5))
    one, two = settled("both charts on the time range panned in the first", lambda: view(1)["behind"] > 4000)
    assert abs(one["from"] - two["from"]) < 500 and abs(one["to"] - two["to"]) < 500, (one, two)
    pause = charts.locator(".chart-pause")
    pause.first.click()
    expect(pause.nth(1)).to_have_text("Resume")
    # A paused chart stays where it is: its view is the same for a second (a running chart moves by a second).
    steady(lambda: view(1)["to"], quiet=1.0)
    pause.nth(1).click()
    expect(pause.first).to_have_text("Pause")
    charts.locator(".chart-reset").nth(1).click()
    settled("the first view of both charts after Reset Zoom with Lock Scale", lambda: view(0)["zoomed"] == "false" and view(1)["zoomed"] == "false")
    lock.click()
    expect(lock).to_have_attribute("aria-pressed", "false")
    wheel(1, 0.5, 0.5, 1)
    one, two = settled("the second chart alone zoomed after Lock Scale is off", lambda: view(1)["zoomed"] == "true")
    assert one["zoomed"] == "false" and near(one["width"], 60000), one
    charts.locator(".chart-reset").nth(1).click()

    collapse = charts.locator(".chart-collapse")
    expect(charts.locator(".chart-title").first).to_have_text(COUNTER)
    collapse.first.click()
    expect(canvas.first).to_be_hidden()
    expect(charts.locator(".chart-channel").first).to_be_hidden()
    expect(collapse.first).to_have_text("Expand")
    expect(canvas.nth(1)).to_be_visible()
    points = int(canvas.first.get_attribute("data-points"))
    collapse.first.click()
    expect(canvas.first).to_be_visible()
    assert int(canvas.first.get_attribute("data-points")) >= points > 0, "the samples of the collapsed chart are lost"
    wait_for("the chart drawn again after Expand", lambda: page.evaluate(DRAWN) > 100)


def test_a_paused_chart_keeps_the_newest_samples_up_to_a_count(page, charts, two_charts):
    charts.locator(".chart-pause").first.click()
    kept = page.evaluate("""(name) => {
        const tab = document.querySelector("charts-tab");
        const data = tab.data.get(tab.charts[0].id);
        data.length = 0;
        for (let n = 0; n <= 200000; n += 1) {
            tab.accept({ ground_time: "2026-01-01T00:00:00Z", flight_time: { seconds: n, microseconds: 0 }, body: { name, value: n } });
        }
        return [data.length, data[0].y, data.at(-1).y]; }""", COUNTER)
    charts.locator(".chart-pause").first.click()
    assert kept == [200000, 1, 200000], kept


def test_a_paused_chart_keeps_its_samples_and_its_view_when_another_chart_is_removed(page, charts, two_charts):
    canvas = two_charts
    pause = charts.locator(".chart-pause").first
    pause.click()
    expect(pause).to_have_text("Resume")
    # The samples of the chart, and its axis against the present it was paused at.
    shown = """() => { const canvas = document.querySelector("charts-tab canvas"); const x = Chart.getChart(canvas).scales.x;
        const frozen = document.querySelector("charts-tab").charts[0].frozen;
        return [canvas.dataset.points, canvas.dataset.first, x.max - x.min, Math.abs(x.max - frozen) < 2000, frozen]; }"""
    held = page.evaluate(shown)
    assert int(held[0]) > 0 and held[2:4] == [60000, True], held
    charts.locator(".chart-remove").nth(1).click()
    expect(canvas).to_have_count(1)
    assert page.evaluate(shown) == held
    wait_for("the paused chart drawn again", lambda: page.evaluate(DRAWN) > 100)
    expect(pause).to_have_text("Resume")


def test_a_data_window_that_is_not_a_positive_number_is_refused(page, charts, two_charts, gds):
    canvas = two_charts.first
    span = charts.locator(".chart-span").first
    window = '() => document.querySelector("charts-tab").charts[0].span'
    # The field says what it sets: what is kept, not what the scrolling axis shows.
    said = span.get_attribute("title") or ""
    assert "scrolling chart keeps" in said and "last 60 s" in said and "anchored" in said, said
    charts.locator("#chart-help").click()
    expect(charts.locator("#chart-help-text")).to_contain_text("Data Window is the seconds of samples a scrolling chart keeps")
    for text in ("-5", "0", "0.5", ""):
        span.fill(text)
        span.press("Tab")
        expect(span).to_have_value("3600")
        assert page.evaluate(window) == 3600, text
    # The samples are kept, and the next one is too.
    before = points(canvas)
    assert before > 0, "the chart dropped its samples"
    gds.send(NO_OP)
    wait_for("the next point in the chart", lambda: points(canvas) > before)
    span.fill("120")
    span.press("Tab")
    expect(span).to_have_value("120")
    assert page.evaluate(window) == 120


def test_export_gives_the_points_as_csv_and_the_chart_as_png(page, charts, two_charts):
    with page.expect_download() as download:
        charts.locator(".chart-export-data").first.click()
    lines = open(download.value.path()).read().splitlines()
    plotted = page.evaluate('() => Chart.getChart(document.querySelector("charts-tab canvas")).data.datasets[0].data')
    assert download.value.suggested_filename == f"{COUNTER}.csv" and lines[0] == "time,value", lines[:2]
    assert len(plotted) >= 1 and [(datetime.fromisoformat(a.replace("Z", "+00:00")).timestamp() * 1000, float(b))
                                  for a, b in (line.split(",") for line in lines[1:])] == [
        (float(int(point["x"])), float(point["y"])) for point in plotted], (lines, plotted)
    with page.expect_download() as download:
        charts.locator(".chart-export-image").first.click()
    assert download.value.suggested_filename == f"{COUNTER}.png"
    assert open(download.value.path(), "rb").read(8) == b"\x89PNG\r\n\x1a\n"


def test_export_gives_a_64_bit_value_as_the_record_holds_it(page, charts, gds):
    """A 64-bit integer beyond 2^53 is text in the record, and no number of the page holds it."""
    name, command, value = "Ref.typeDemo.ScalarU64Ch", "Ref.typeDemo.SEND_SCALARS", "9007199254740993"
    charts.locator(".chart-channel").first.select_option(name)
    canvas = charts.locator("canvas")
    expect(canvas).to_have_count(1)
    members = {member: "1" for member in "i8 i16 i32 i64 u8 u16 u32 f32 f64".split()}
    gds.client.send_command(command, {"scalar_input": {**members, "u64": value}})
    wait_for("a point in the chart", lambda: points(canvas))
    assert samples(gds, name)[-1]["body"]["value"] == value, samples(gds, name)[-1]
    with page.expect_download() as download:
        charts.locator(".chart-export-data").first.click()
    lines = open(download.value.path()).read().splitlines()
    assert [line.split(",")[1] for line in lines[1:]] == [value], lines


def test_load_gives_a_chart_per_known_channel_of_the_file_and_names_the_others(page, charts, two_charts, gds):
    canvas = two_charts
    _, array = array_channel(gds)
    charts.locator(".chart-remove").first.click()
    expect(canvas).to_have_count(1)
    expect(charts.locator(".chart-channel").first).to_have_value(f"{array}.1")
    channels = gds.client.dictionary()["telemetryChannels"]
    enumerations = {t["qualifiedName"] for t in gds.client.dictionary()["typeDefinitions"] if t["kind"] == "enum"}
    number = next(c["name"] for c in channels if c["type"]["kind"] in ("integer", "float") and c["name"] != COUNTER)
    choice = next(c["name"] for c in channels if c["type"]["name"] in enumerations)
    text = next(c["name"] for c in channels if c["type"]["kind"] == "string")
    # One chart per known name of the file, each selection list showing the channel its chart plots.
    listed = [number, COUNTER, "Not.a.Channel", choice, text]
    with open(f"{gds.out}/charts.txt", "w") as file:
        file.write("\n".join(listed) + "\n")
    charts.locator("#chart-load").set_input_files(f"{gds.out}/charts.txt")
    expect(canvas).to_have_count(3)
    shown = lambda: page.evaluate('() => [...document.querySelectorAll("charts-tab .chart-channel")].map((s) => s.selectedOptions[0].textContent)')
    gds.send(NO_OP)
    wait_for("a point in the loaded chart of the counter", lambda: int(canvas.nth(2).get_attribute("data-points") or 0))
    counted = [float(r["body"]["value"]) for r in gds.records(CHANNEL) if r["body"]["name"] == COUNTER]
    assert float(canvas.nth(2).get_attribute("data-first")) in counted, "the loaded chart of the counter plots another channel"
    assert shown() == [f"{array}.1", *listed[:2]], f"selection lists after Load: {shown()}"
    expect(charts.locator(".chart-title"), "titles and selection lists differ after Load").to_have_text(shown())
    assert page.evaluate('() => [...document.querySelectorAll("charts-tab canvas")].map((c) => Chart.getChart(c).data.datasets[0].label)') == shown()
    expect(charts.locator("#chart-unknown")).to_have_text("Not loaded, no such channel in the dictionary: Not.a.Channel")
    expect(charts.locator("#chart-uncharted")).to_have_text(
        f"Not loaded, a channel that is not a number cannot be charted: {choice}, {text}")
    for _ in range(2):
        charts.locator(".chart-remove").last.click()
    expect(canvas).to_have_count(1)
    assert shown() == [f"{array}.1"], f"selection list after two charts are removed: {shown()}"


# The flight side of the tests below: its clock counts the seconds since it started (time base 1).
STARTED = 5000


def frame(payload):
    """A packet in the F Prime framing."""
    head = b"\xde\xad\xbe\xef" + struct.pack(">I", len(payload))
    return head + payload + struct.pack(">I", zlib.crc32(head + payload))


@pytest.fixture
def stored(browser, groundkit_bin, dictionary_kept, out, problems):
    """A GDS without Ref and a page of it on Charts. `send(count)` is the flight side: that many more samples of
    the counter, valued 0, 1, 2... and a second of flight time apart, waited for until the GDS holds them."""
    with open(dictionary_kept) as file:
        identifier = next(c["id"] for c in json.load(file)["telemetryChannels"] if c["name"] == COUNTER)
    gds = Gds(groundkit_bin, out, "--framing", "fprime", dictionary=dictionary_kept)
    sent = []
    try:
        with socket.create_connection(("127.0.0.1", gds.link_port)) as link:
            def send(count):
                values = range(len(sent), len(sent) + count)
                link.sendall(b"".join(frame(struct.pack(">HIHBIII", 1, identifier, 1, 0, STARTED + n, 0, n)) for n in values))
                sent.extend(values)
                wait_for("the samples stored", lambda: gds.client.status()["counters"].get(f"kind.{CHANNEL}", 0) == len(sent))

            page = open_page(browser, gds.url, problems)
            show(page, "charts")
            yield gds, page, send
            page.context.close()
    finally:
        gds.stop()
    # The browser logs each request the GDS refuses (422); that is no error of the page.
    errors = [problem for problem in problems if "status of 422" not in problem]
    assert not errors, errors


FILLED = '() => { const tab = document.querySelector("charts-tab"); return tab.fill(tab.charts[0].id); }'
# Chart.js works on the whole array of a chart at each addition to it: `additions` counts them from then on.
COUNTED = """() => { const push = Array.prototype.push; window.additions = 0;
    Array.prototype.push = function (...items) { if (this._chartjs) window.additions += 1; return push.apply(this, items); }; }"""
PLOTTED = '() => Chart.getChart(document.querySelector("charts-tab canvas")).data.datasets[0].data.map((p) => [p.x, p.y])'


def test_a_chart_holds_each_sample_once_from_the_stored_ones_to_those_that_arrive(stored):
    """The stored samples are asked for by the time the GDS received them and plotted by the time of the flight
    software, which here is decades from it; those that arrive while they are read are neither lost nor twice."""
    gds, page, send = stored
    charts = page.locator("charts-tab")
    canvas = charts.locator("canvas")
    span = charts.locator(".chart-span").first
    expected = lambda count: [[(STARTED + n) * 1000, n] for n in range(count)]  # noqa: E731
    send(30)
    # A data window that ended before the samples were received holds none of them, whatever their flight time.
    span.fill("1")
    span.press("Tab")
    newest = datetime.fromisoformat(gds.records(CHANNEL)[-1]["ground_time"].replace("Z", "+00:00")).timestamp() * 1000
    page.wait_for_function("(newest) => gk.clock.now() - newest > 1500", arg=newest)
    with page.expect_response(lambda response: "/records?" in response.url) as answer:
        charts.locator(".chart-channel").first.select_option(COUNTER)
    assert answer.value.json() == {"records": [], "next": None}
    expect(canvas).to_have_attribute("data-points", "0")
    # A wider one is filled with them. Samples arrive while the stored ones are read.
    held = []
    page.route("**/api/v1/records?*", lambda route: route.continue_() if held else held.append(route))
    span.fill("3600")
    span.press("Tab")
    wait_for("the request for the stored samples", lambda: held)
    send(5)
    wait_for("the samples that arrived in the chart", lambda: points(canvas) == 5)
    held[0].continue_()
    wait_for("the stored samples in the chart", lambda: points(canvas) == 35)
    assert page.evaluate(PLOTTED) == expected(35)
    expect(charts.locator(".chart-apart")).to_have_count(1)
    expect(charts.locator(".chart-history-note")).to_have_count(0)
    send(5)
    wait_for("the samples that arrived in the chart", lambda: points(canvas) == 40)
    assert page.evaluate(PLOTTED) == expected(40)
    # A window made wider again reads the samples the chart holds: each is there once.
    span.fill("7200")
    span.press("Tab")
    page.evaluate(FILLED)
    assert page.evaluate(PLOTTED) == expected(40)
    # An anchored chart keeps the samples it holds that a wider window does not reach.
    charts.locator(".chart-mode").first.select_option("anchored")
    wait_for("the stored samples in the anchored chart", lambda: points(canvas) == 40)
    span.fill("1")
    span.press("Tab")
    page.wait_for_function("(newest) => gk.clock.now() - newest > 2500", arg=newest)
    span.fill("2")
    span.press("Tab")
    page.evaluate(FILLED)
    assert page.evaluate(PLOTTED) == expected(40)
    # A chart of a saved file starts with them too.
    with open(f"{gds.out}/charts.txt", "w") as file:
        file.write(COUNTER + "\n")
    charts.locator("#chart-load").set_input_files(f"{gds.out}/charts.txt")
    wait_for("the stored samples in the loaded chart", lambda: points(canvas.nth(1)) == 40)


def test_a_chart_starts_with_the_newest_stored_samples_up_to_a_count_and_says_so(stored):
    gds, page, send = stored
    charts = page.locator("charts-tab")
    canvas = charts.locator("canvas")
    note = charts.locator(".chart-history-note")
    send(50010)
    page.evaluate(COUNTED)
    charts.locator(".chart-span").first.fill("86400")
    charts.locator(".chart-span").first.press("Tab")
    charts.locator(".chart-channel").first.select_option(COUNTER)
    expect(note).to_contain_text("the newest 50,000", timeout=60000)
    plotted = page.evaluate(PLOTTED)
    assert len(plotted) == 50000 and plotted[0] == [(STARTED + 10) * 1000, 10] and plotted[-1][1] == 50009, (len(plotted), plotted[0], plotted[-1])
    assert page.evaluate("additions") == 5
    # Without `History` the chart has nothing to say of them.
    charts.locator(".chart-history").first.uncheck()
    expect(note).to_have_count(0)
    expect(canvas).to_have_attribute("data-points", "0")
    send(1)
    wait_for("the sample that arrived in the chart", lambda: points(canvas) == 1)
    assert page.evaluate(PLOTTED) == [[(STARTED + 50010) * 1000, 50010]]


def test_a_chart_whose_stored_samples_cannot_be_read_says_so_and_plots_those_that_arrive(stored):
    gds, page, send = stored
    charts = page.locator("charts-tab")
    canvas = charts.locator("canvas")
    send(3)
    refuse_once(page, "**/api/v1/records?*from=*")
    charts.locator(".chart-channel").first.select_option(COUNTER)
    expect(charts.locator(".chart-history-note")).to_contain_text("The stored samples could not be read (try later)")
    expect(canvas).to_have_attribute("data-points", "0")
    send(2)
    wait_for("the samples that arrived in the chart", lambda: points(canvas) == 2)


def test_a_chart_of_a_gds_that_does_not_say_where_it_is_says_so_and_plots_the_samples_that_arrive(stored):
    gds, page, send = stored
    charts = page.locator("charts-tab")
    canvas = charts.locator("canvas")
    send(3)
    refused = '{"error":{"code":"invalid","message":"try later"}}'
    page.route("**/api/v1/status", lambda route: route.fulfill(status=422, content_type="application/json", body=refused))
    charts.locator(".chart-channel").first.select_option(COUNTER)
    expect(charts.locator(".chart-history-note")).to_contain_text("The stored samples could not be read (try later)")
    page.unroute("**/api/v1/status")
    expect(canvas).to_have_attribute("data-points", "0")
    send(2)
    wait_for("the samples that arrived in the chart", lambda: points(canvas) == 2)


def test_a_chart_widget_starts_with_the_newest_stored_samples_up_to_a_count_and_says_so(stored):
    """Here and not in test_dashboard.py: the widget is of the file of Charts, and this GDS has the samples."""
    gds, page, send = stored
    send(50010)
    page.evaluate(COUNTED)
    show(page, "dashboard")
    definition = json.dumps({"widgets": [{"type": "chart", "channel": COUNTER, "window": 86400}]})
    page.locator("#dashboard-file").set_input_files({"name": "counter.json", "mimeType": "application/json", "buffer": definition.encode()})
    expect(page.locator("gk-widget-chart .note")).to_contain_text("the newest 50,000", timeout=60000)
    assert page.evaluate('() => document.querySelector("gk-widget-chart").draw()') is None
    expect(page.locator("gk-widget-chart canvas")).to_have_attribute("data-points", "50000")
    assert page.evaluate("additions") == 5
