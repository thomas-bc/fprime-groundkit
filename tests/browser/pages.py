"""What a check does in the page: open it, show a tab, read a table, send a command from the form."""
import itertools

from playwright.sync_api import expect

from lib.gds import CHANNEL, EVENT
from lib.process import wait_for

# In the order of the Python GDS page, then the tab it does not have.
TABS = {"commands": "Commanding", "events": "Events", "channels": "Channels", "uplink": "Uplink", "downlink": "Downlink",
        "dictionary": "Dictionaries", "charts": "Charts", "logs": "Logs", "sequences": "Sequences", "dashboard": "Dashboard",
        "advanced": "Advanced", "data-products": "Data Products"}
# The custom element of each tab.
ELEMENTS = {"commands": "commands-tab", "events": "events-tab", "channels": "channels-tab",
            "dictionary": "dictionary-tab", "logs": "logs-tab", "advanced": "advanced-tab",
            "uplink": "groundkit-uplink", "downlink": "groundkit-downlink", "data-products": "data-products-tab",
            "charts": "charts-tab", "sequences": "groundkit-sequences", "dashboard": "dashboard-tab"}
HTML = '<img src=x onerror=injected=1><b>x</b>'  # within the 40 characters of the argument
NO_OP = "CdhCore.cmdDisp.CMD_NO_OP"
NO_OP_STRING = "CdhCore.cmdDisp.CMD_NO_OP_STRING"
TEST_CMD = "CdhCore.cmdDisp.CMD_TEST_CMD_1"
COUNTER = "CdhCore.cmdDisp.CommandsDispatched"


def open_page(browser, url, problems):
    """A page of the UI in a context of its own, ready: every tab module loaded. Page errors are collected."""
    page = browser.new_context(viewport={"width": 1400, "height": 850}).new_page()
    page.on("pageerror", lambda error: problems.append(str(error)))
    page.on("console", lambda message: problems.append(message.text) if message.type == "error" else None)
    page.goto(url)
    page.wait_for_selector("body[data-ready=true]")
    return page


def refuse_once(page, url):
    """The first request of the page to `url` is answered `try later` with status 422; the later ones reach the GDS."""
    refused = []

    def once(route):
        if refused:
            route.continue_()
        else:
            refused.append(route.request.url)
            route.fulfill(status=422, content_type="application/json", body='{"error":{"code":"invalid","message":"try later"}}')
    page.route(url, once)


def show(page, tab):
    page.click(f"#tabs button[data-tab={tab}]")
    page.wait_for_selector(f"#tabs button[data-tab={tab}][aria-selected=true]")


# The cells of a table of the UI, by column name.
ROWS = """(table) => [...table.querySelectorAll("tbody tr")].map((row) =>
    Object.fromEntries([...row.querySelectorAll("td[data-col]")].map((cell) => [cell.dataset.col, cell.textContent.trim()])))"""


def rows(page, table):
    return page.eval_on_selector(table, ROWS)


def column(page, table, key):
    return page.eval_on_selector_all(f"#{table} tbody td[data-col={key}]", "(all) => all.map((c) => c.textContent)")


def choose(page, name):
    """Select a command in the list of the Commanding tab."""
    page.select_option("#command-select", name)
    expect(page.locator("#command-name")).to_contain_text(name)


def events_named(page, name):
    return [r for r in rows(page, "#events-table") if r["name"].endswith(name)]


def counter(page):
    """The value of the command counter in the Channels tab; None when it has no row."""
    found = [r for r in rows(page, "#channels-table") if r["name"] == COUNTER]
    return int(found[0]["value"]) if found else None


def array_channel(gds):
    """A channel of the flight software that is an array of at least two numbers and has a value: (component, name)."""
    dictionary = gds.client.dictionary()
    arrays = {t["qualifiedName"] for t in dictionary["typeDefinitions"]
              if t["kind"] == "array" and t["size"] >= 2 and t["elementType"]["kind"] in ("integer", "float")}
    names = [c["name"] for c in dictionary["telemetryChannels"] if c["type"]["name"] in arrays]

    def sampled():
        have = {r["body"]["name"] for r in gds.client.latest(CHANNEL)}
        return [name for name in names if name in have]
    name = wait_for("a sample of an array channel", sampled)[0]
    return name.rsplit(".", 1)[0], name


def nothing_injected(page):
    """The markup of `HTML` was shown as text: no element of it is in the tab and its script did not run."""
    found = page.evaluate("""() => [window.injected === undefined,
        document.querySelectorAll('#tab img, #tab b, #tab script').length]""")
    assert found == [True, 0], found


_MARKERS = itertools.count()


def settled(gds):
    """Send a marker command and wait until Ref has completed it: every command sent before is done.

    Returns the sequence number of that completion; no event of an earlier command comes after it.
    """
    text = f"marker {next(_MARKERS)}"
    gds.send(NO_OP_STRING, text)

    def completion():
        events = gds.records(EVENT)
        marker = [at for at, r in enumerate(events) if r["body"].get("args", {}).get("message") == text]
        return marker and [int(r["seq"]) for r in events[marker[0]:] if r["body"]["name"].endswith("OpCodeCompleted")]
    return wait_for("the marker command to complete", completion)[0]


def run(gds, name, *args):
    """Send a command through the API and wait until Ref has completed it."""
    gds.send(name, *args)
    return settled(gds)


def dispatched_since(gds, after):
    """The commands Ref reports as dispatched after the record `after`."""
    return [r for r in gds.records(EVENT, after_seq=after) if r["body"]["name"].endswith("OpCodeDispatched")]


def flown(gds):
    """The command records of what went to the flight software."""
    return [r for r in gds.records("fprime.command") if r["body"]["outcome"] != "rejected"]


# The order of a sorted column: its empty texts, its numbers by value (`0x` identifiers among them), its other texts.
SORTED = """(texts) => {
    const key = (text) => (text.trim() === "" ? [0, 0] : Number.isNaN(Number(text)) ? [2, 0] : [1, Number(text)]);
    return texts.slice().sort((a, b) => {
        const [group, x] = key(a), [other, y] = key(b);
        return group - other || x - y || a.localeCompare(b, undefined, { numeric: true });
    });
}"""


def sort_and_hide_columns(page, tab, table, keys, live):
    """As the tables of the Python GDS page: a click on a header sorts by the text of that column, ascending,
    then descending, then as received; each column has a box that hides it. `live`: rows keep arriving."""
    def click(key, order):
        # The header says the order in the drawing that puts the rows in it: the rows are read after that.
        page.click(f"#{table} th[data-col={key}]")
        expect(page.locator(f"#{table} th[data-col={key}]")).to_have_attribute("aria-sort", order)

    for key in keys:
        received = column(page, table, key)
        click(key, "ascending")
        up = column(page, table, key)
        # With rows arriving, the texts read after the click are compared with themselves in order.
        assert up == page.evaluate(SORTED, up if live else received), f"{tab} {key}: not ascending"
        click(key, "descending")
        down = column(page, table, key)
        if live:
            up = page.evaluate(SORTED, down)
        assert down == up[::-1], f"{tab} {key}: not descending"
        assert live or sorted(column(page, table, key)) == sorted(up)
        click(key, "none")
        if not live:
            assert column(page, table, key) == received, f"{tab} {key}: the order received is not back"
        page.click(f"#{tab}-columns summary")
        page.uncheck(f"#{tab}-{key}")
        expect(page.locator(f"#{table} th[data-col={key}]")).to_have_count(0)
        expect(page.locator(f"#{table} tbody td[data-col={key}]")).to_have_count(0)
        page.check(f"#{tab}-{key}")
        page.click(f"#{tab}-columns summary")
        expect(page.locator(f"#{table} th[data-col={key}]")).to_be_visible()
