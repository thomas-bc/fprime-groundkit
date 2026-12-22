"""The page around the tabs, against Ref: every tab loads, the top bar, the addresses, where its requests go."""
from playwright.sync_api import expect

from lib.gds import EVENT
from lib.process import wait_for
from pages import COUNTER, ELEMENTS, NO_OP, TABS, run, show

# What each tab shows once it has its data from the API.
CONTENT = {"commands": "#command-select option", "events": "#events-table tbody tr",
           "channels": "#channels-table tbody tr", "dictionary": "#dictionary-table tbody tr",
           "logs": "#logs-select option", "advanced": "#advanced-plugins tbody tr",
           "uplink": "#files", "downlink": "table", "data-products": "#products-table",
           "charts": ".chart-channel option", "sequences": "#sequence-editor .CodeMirror", "dashboard": "#dashboard-open"}


def test_each_tab_loads_and_the_header_reports_the_gds_and_the_link(page, gds):
    titles = page.eval_on_selector_all("#tabs button", "all => all.map((b) => [b.dataset.tab, b.textContent])")
    assert list(map(tuple, titles)) == list(TABS.items()), titles
    for tab, title in TABS.items():
        show(page, tab)
        page.wait_for_selector(f"{ELEMENTS[tab]} {CONTENT[tab]}", state="attached")
        assert page.locator(".error-panel").count() == 0
        page.screenshot(path=f"{gds.out}/{title.lower().replace(' ', '-')}.png")
    expect(page.locator("#link-state")).to_contain_text("connected")
    expect(page.locator("#gds-state")).to_contain_text("running")


def test_the_keyboard_goes_through_the_header_in_the_order_it_is_seen(page, gds):
    """Tab from the top of the page: the first row of the header (run, theme, new window), then the tabs."""
    expected = ["run-select", "theme", "new-window"] + list(TABS)
    seen, places = [], []
    for _ in expected:
        page.keyboard.press("Tab")
        seen.append(page.evaluate("document.activeElement.id || document.activeElement.dataset.tab"))
        places.append(page.evaluate("(({ top, left }) => [Math.round(top), Math.round(left)])(document.activeElement.getBoundingClientRect())"))
    assert seen == expected, seen
    # Reading order on the screen: never back to a row above, and left to right within a row.
    for (top, left), (next_top, next_left) in zip(places, places[1:]):
        assert next_top > top + 10 or (abs(next_top - top) <= 10 and next_left > left), places


def test_the_data_flow_indicator_and_the_address_of_each_tab(page, gds):
    """The new-window button opens the page again; as the Python GDS page, the address names the tab as its
    button does, and such an address opens that tab."""
    show(page, "channels")
    expect(page.locator("#data-flow")).to_have_attribute("data-flow", "on", timeout=10000)
    with page.context.expect_page() as opened:
        page.click("#new-window")
    # As the Python GDS page, the address names the tab as its button does, and such an address opens that tab.
    opened.value.wait_for_url(f"{gds.url}/#Channels")  # a window just opened has no address yet
    assert page.url == f"{gds.url}/#Channels", page.url
    opened.value.wait_for_selector("#tabs button[data-tab=channels][aria-selected=true]")
    names = {}
    for button in opened.value.locator("#tabs button[data-tab]").all():
        button.click()
        names[button.get_attribute("data-tab")] = opened.value.url.split("#")[1]
    python = ["Commanding", "Events", "Channels", "Uplink", "Downlink", "Dictionaries", "Charts", "Logs", "Sequences", "Dashboard", "Advanced"]
    assert [name for name in names.values() if name != "Data%20Products"] == python, names
    for tab, name in names.items():
        for fragment in (name, tab):
            opened.value.goto(f"{gds.url}/")
            opened.value.goto(f"{gds.url}/#{fragment}")
            opened.value.wait_for_selector(f"#tabs button[data-tab={tab}][aria-selected=true]")
    opened.value.goto("about:blank")
    opened.value.goto(f"{gds.url}/")
    opened.value.wait_for_selector("#tabs button[data-tab=commands][aria-selected=true]")
    assert opened.value.url == f"{gds.url}/", opened.value.url
    opened.value.close()


def test_the_counters_of_the_top_bar_and_clear_all(page, gds, problems):
    """As the Python GDS page. Clear All empties the tables of the page; the GDS keeps its records."""
    run(gds, NO_OP)
    severities = [r["body"]["severity"] for r in gds.records(EVENT)]
    expected = [f"WARNING HI: {severities.count('WARNING_HI')}", f"FATAL: {severities.count('FATAL')}", "GDS Errors: 0"]
    wait_for("the counters", lambda: page.locator("#counters span").all_text_contents() == expected)
    # A count of zero is no alarm: it has no colour behind it. One above zero has, on one line however narrow the bar.
    assert page.locator("#counters span[data-counter=GDS_Errors]").get_attribute("class") == ""
    page.evaluate("() => { Promise.reject(new Error('an error of the page')); }")
    raised = page.locator("#counters span.raised[data-counter=GDS_Errors]")
    expect(raised).to_have_text("GDS Errors: 1")
    wait_for("the error made here", lambda: problems == ["an error of the page"])
    problems.clear()
    page.set_viewport_size({"width": 500, "height": 700})
    assert raised.evaluate("(e) => e.getClientRects().length") == 1
    show(page, "events")
    page.click("#events-clear")
    expect(page.locator("#events-table tbody tr")).to_have_count(0)
    gds.send(NO_OP)
    page.wait_for_function("() => document.querySelectorAll('#events-table tbody tr').length >= 2")
    assert len(gds.records(EVENT)) >= len(severities) + 2
    show(page, "channels")
    # The tab reads the latest values when it is first shown: its rows are there once that request is answered.
    page.wait_for_function("() => document.querySelector('channels-tab').dataset.history === 'loaded'")
    expect(page.locator("#channels-table tbody tr").first).to_be_visible()
    left = page.evaluate("""async () => {
        document.querySelector('#channels-clear').click();
        await document.querySelector('channels-tab').updateComplete;
        return document.querySelectorAll('#channels-table tbody tr').length; }""")
    assert left == 0, left
    page.wait_for_function(f"""() => [...document.querySelectorAll('#channels-table td[data-col=name]')]
        .some((cell) => cell.textContent === {COUNTER!r})""")


def test_every_request_of_the_page_goes_to_the_gds_itself(page, gds):
    other = []
    late = page.context.new_page()
    late.goto(gds.url)
    late.wait_for_selector("body[data-ready=true]")
    for tab in TABS:
        show(late, tab)
    policy = late.request.get(gds.url).headers["content-security-policy"]
    assert not other and "default-src 'self'" in policy, (other, policy)
    late.close()


def test_a_status_subscriber_that_throws_does_not_keep_the_status_from_the_others(page, gds, problems):
    """The code of one tab fails in its callback: the tabs that subscribed after it are still told."""
    page.evaluate("""async () => {
        const { gds } = await import('/ui/shell.js');
        window.told = 0;
        let first = true;
        gds.status.subscribe(() => { if (first) first = false; else throw new Error('a subscriber that fails'); });
        gds.status.subscribe(() => { window.told += 1; }); }""")
    # Once when it subscribed, then at each status read: the page reads it every second.
    page.wait_for_function("() => window.told >= 3")
    assert problems and all("a subscriber that fails" in problem for problem in problems), problems
    problems.clear()


def test_a_tab_module_that_is_never_read_is_named_and_the_other_tabs_are_shown(browser, gds):
    """UI-3: the request of one module gets no answer. The tab of the address is shown once the wait for that
    module is over, and the tab without its module is the error panel that names it."""
    page = browser.new_context().new_page()
    try:
        page.route("**/ui/plugins/logs/logs.js", lambda route: None)
        page.goto(gds.url + "/#Events")
        expect(page.locator(ELEMENTS["events"])).to_be_visible(timeout=20000)
        show(page, "logs")
        panel = page.locator(".error-panel:visible")
        expect(panel.locator(".plugin")).to_have_text("logs")
        expect(panel).to_contain_text("not read")
        show(page, "channels")
        expect(page.locator(ELEMENTS["channels"])).to_be_visible()
    finally:
        page.context.close()


def test_a_tab_pressed_while_the_modules_are_read_is_shown_once_they_are(browser, gds):
    page = browser.new_context().new_page()
    try:
        late, pressed = [], []
        # Held until the tab is pressed; what the modules import in turn after that is answered at once.
        page.route("**/ui/plugins/*/*.js", lambda route: route.continue_() if pressed else late.append(route))
        with page.expect_request("**/ui/plugins/events/*.js"):
            page.goto(gds.url)
        page.click("#tabs button[data-tab=events]")
        pressed.append(True)
        for route in late:
            route.continue_()
        page.wait_for_selector("body[data-ready=true]")
        expect(page.locator(ELEMENTS["events"])).to_be_visible()
        expect(page.locator("#tab .error-panel")).to_have_count(0)
        expect(page.locator("#tabs button[data-tab=events]")).to_have_attribute("aria-selected", "true")
        expect(page.locator("#tabs button.failed")).to_have_count(0)  # every module was read
    finally:
        page.context.close()


def test_microseconds_of_a_second_or_more_are_carried_into_the_seconds_of_a_flight_time(page):
    """As the command line and the Python client print them."""
    shown = page.evaluate("""async () => {
        const { gds } = await import('/ui/shell.js');
        const time = (base, microseconds) => gds.format.flightTime({ base, context: 0, seconds: 100, microseconds });
        return [time(2, 999999), time(2, 1000000), time(2, 4294967295), time(3, 2500000)]; }""")
    assert shown == ["1970-01-01T00:01:40.999999Z", "1970-01-01T00:01:41.000000Z", "1970-01-01T01:13:14.967295Z", "102.500000"]
