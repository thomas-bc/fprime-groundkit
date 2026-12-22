"""A page left open while the GDS is restarted on the same database, and a stored run read after it."""
import os
import re
import signal
import sqlite3

import pytest
from playwright.sync_api import expect

from conftest import with_ref
from lib.gds import EVENT, Gds
from lib.process import wait_for
from pages import NO_OP, choose, events_named, flown, open_page, rows, run, show

COMMAND, PRODUCT = "fprime.command", "fprime.data_product"


@pytest.fixture(scope="module")
def gds(groundkit_bin, ref_bin, dictionary, module_out):
    with with_ref(groundkit_bin, ref_bin, dictionary, module_out, "--database", f"{module_out}/operator.db") as gds:
        yield gds


@pytest.fixture
def page(browser, gds):
    """A page of the GDS, ready. The test fails when the page had a script error."""
    problems = []
    page = open_page(browser, gds.url, problems)
    yield page
    page.context.close()
    # The browser logs each request a stopped GDS does not answer, and each one refused: no error of the page.
    errors = [problem for problem in problems if not problem.startswith(("Failed to load resource", "WebSocket connection"))]
    assert not errors, errors


def test_a_page_open_across_a_restart_moves_to_the_new_live_run_and_a_stored_run_keeps_its_data_product(page, gds):
    product = gds.downlink_data_product()
    show(page, "data-products")
    expect(page.locator("#products-table tbody tr")).to_have_count(1, timeout=30000)
    show(page, "events")
    expect(page.locator("#notice")).to_be_hidden()
    assert page.locator("#run-select option").all_text_contents()[0].strip() == "Run 1 (live)"
    gds.stop()
    expect(page.locator("#gds-state .badge")).to_have_text("unreachable", timeout=10000)
    gds.start()
    # Run 2 is the live one everywhere: the notice, the selector, the footer, the events, the command sent.
    expect(page.locator("#notice")).to_contain_text(re.compile(r"run 1, started [-0-9]{10} [:0-9]{8}, is over"), timeout=30000)
    page.wait_for_selector("body[data-ready=true]")
    expect(page.locator("#run-select option:checked")).to_have_text("Run 2 (live)")
    expect(page.locator("#status")).to_contain_text("Run 2")
    show(page, "commands")
    choose(page, NO_OP)
    page.click("#command-send")
    show(page, "events")
    page.wait_for_function("() => document.querySelector('events-tab').dataset.history === 'loaded'")
    page.wait_for_function("""() => [...document.querySelectorAll('#events-table td[data-col=name]')]
        .some((cell) => cell.textContent.endsWith('NoOpReceived'))""", timeout=30000)
    assert len(events_named(page, "NoOpReceived")) == 1 and [r["run"] for r in flown(gds)] == [2]
    page.click("#notice button")
    expect(page.locator("#notice")).to_be_hidden()
    # The stored run lists the product it indexed.
    page.select_option("#run-select", "1")
    # The page of the stored run, not the one being left.
    expect(page.locator("#stored-run")).to_be_visible()
    page.wait_for_selector("body[data-ready=true]")
    expect(page.locator("#notice")).to_be_hidden()
    show(page, "data-products")
    expect(page.locator("#products-table tbody tr")).to_have_count(1)
    expect(page.locator("#products-table tbody tr")).to_contain_text(product)


def test_a_page_that_shows_a_stored_run_across_a_restart_stays_on_it_and_read_only(page, gds):
    """Never writable without the operator choosing the live run."""
    live = gds.client.status()["run"]
    for tab in ("events", "data-products"):
        page.select_option("#run-select", "1")
        expect(page.locator("#stored-run")).to_be_visible()
        page.wait_for_selector("body[data-ready=true]")
        show(page, tab)
        gds.stop()
        gds.start()
        live += 1
        expect(page.locator("#notice")).to_contain_text("still shows stored run 1", timeout=30000)
        page.wait_for_selector("body[data-ready=true]")
        expect(page.locator("#stored-run")).to_be_visible()
        expect(page.locator("#run-select option:checked")).to_contain_text("Run 1 ")
        expect(page.locator("#run-select option").first).to_have_text(f"Run {live} (live)")
        assert "run=1" in page.url
        show(page, "commands")
        choose(page, NO_OP)
        expect(page.locator("#command-send")).to_be_disabled()
        page.click("#notice button")
        expect(page.locator("#notice")).to_be_hidden()
    # The operator chooses the live run: the page is writable again.
    page.select_option("#run-select", str(live))
    expect(page.locator("#stored-run")).to_be_hidden()
    page.wait_for_selector("body[data-ready=true]")
    show(page, "commands")
    expect(page.locator("#command-send")).to_be_enabled()


def test_a_page_that_shows_a_run_that_is_over_as_live_sends_no_command(page, gds):
    """The page has not yet learned of the restart: the GDS refuses what it sends and the page moves on."""
    live = gds.client.status()["run"]
    sent = len(flown(gds))
    # What the page would do in the instant between a restart and its next request: name the run before.
    page.route(re.compile(r"/api/v1/commands(\?|$)"), lambda route: route.continue_(headers={**route.request.headers, "x-groundkit-run": str(live - 1)}))
    choose(page, NO_OP)
    page.click("#command-send")
    expect(page.locator("#notice")).to_contain_text("The GDS was restarted", timeout=30000)
    assert len(flown(gds)) == sent


def test_a_file_chosen_in_a_page_that_shows_a_run_that_is_over_as_live_is_not_queued(page, gds):
    """The file goes through `gds.api` as a command does: with the run the page takes for the live one."""
    seen = []
    page.on("request", lambda request: seen.append(request.headers.get("x-groundkit-run")) if "/files/uplink?" in request.url else None)
    live = gds.client.status()["run"]
    queued = len(gds.client.get("/files/uplink")["files"])
    page.route("**/api/v1/files/uplink?*", lambda route: route.continue_(headers={**route.request.headers, "x-groundkit-run": str(live - 1)}))
    show(page, "uplink")
    uplink = page.locator("groundkit-uplink")
    uplink.locator("#files").set_input_files({"name": "late.bin", "mimeType": "application/octet-stream", "buffer": b"late"})
    uplink.get_by_role("button", name="Begin Uplink").click()
    expect(page.locator("#notice")).to_contain_text("The GDS was restarted", timeout=30000)
    assert seen == [str(live)] and len(gds.client.get("/files/uplink")["files"]) == queued


def test_the_status_bar_names_the_last_record_and_shows_nothing_of_a_gds_that_is_gone(page, gds):
    """`Records` was the last sequence number, not a count; peer, storage and it stayed as if current."""
    bar = page.locator("#status")
    cursor = int(gds.client.status()["cursor"])
    # The bar shows the answer of its last poll, which may be older than the one read here: it comes to it.
    shown = lambda: re.search(r"Last record\s+(\d+)", bar.inner_text())  # noqa: E731
    wait_for("the last record of the status bar", lambda: shown() and int(shown().group(1)) >= cursor)
    expect(bar).to_contain_text(re.compile(r"Storage\s+ok"))
    expect(bar).not_to_contain_text("Records")
    gds.stop()
    expect(page.locator("#gds-state .badge")).to_have_text("unreachable", timeout=10000)
    for label in ("Link peer", "Storage", "Run", "Last record", "Received", "Decode problems"):
        expect(bar).to_contain_text(re.compile(label + r"\s+unknown"))
    expect(bar).to_contain_text("Dictionary Version")
    gds.start()
    expect(bar).to_contain_text(re.compile(r"Storage\s+ok"), timeout=30000)
    expect(bar).to_contain_text(re.compile(r"Run\s+\d+"))
    expect(bar).not_to_contain_text("unknown")


def test_a_sequence_being_written_is_still_there_after_a_restart(page, gds):
    """The page is loaded again when the GDS was restarted: the text and the name of the editor were lost."""
    text = "; not saved yet\nR00:00:00 CdhCore.cmdDisp.CMD_NO_OP\n"
    show(page, "sequences")
    page.fill("#sequence-name", "draft.seq")
    page.evaluate('(value) => document.querySelector("#sequence-editor .CodeMirror").CodeMirror.setValue(value)', text)
    gds.stop()
    expect(page.locator("#gds-state .badge")).to_have_text("unreachable", timeout=10000)
    gds.start()
    expect(page.locator("#notice")).to_contain_text("The GDS was restarted", timeout=30000)
    page.wait_for_selector("body[data-ready=true]")
    show(page, "sequences")
    expect(page.locator("#sequence-name")).to_have_value("draft.seq")
    expect(page.locator("#sequence-name-error")).to_have_count(0)
    page.wait_for_function(
        '(value) => document.querySelector("#sequence-editor .CodeMirror").CodeMirror.getValue() === value', arg=text)
    # Once: a page loaded again by hand starts empty, as before.
    page.reload()
    page.wait_for_selector("body[data-ready=true]")
    show(page, "sequences")
    expect(page.locator("#sequence-name")).to_have_value("")
    assert page.evaluate('() => document.querySelector("#sequence-editor .CodeMirror").CodeMirror.getValue()') == ""


def test_a_gds_that_does_not_answer_is_shown_so_and_a_command_pressed_meanwhile_says_it(page, gds):
    """A frozen GDS (stopped by a signal, a machine out of memory) accepts requests and answers none: the header
    kept `running` and `connected`, and a command pressed showed nothing until the GDS went on."""
    show(page, "commands")
    choose(page, NO_OP)
    before = len(flown(gds))
    os.kill(gds.process.pid, signal.SIGSTOP)
    try:
        expect(page.locator("#gds-state .badge")).to_have_text("not answering", timeout=15000)
        expect(page.locator("#link-state .badge")).to_have_text("unknown")
        page.click("#command-send")
        expect(page.locator("#command-message")).to_contain_text("the GDS did not answer within 5 s; whether it was sent is not known", timeout=15000)
    finally:
        os.kill(gds.process.pid, signal.SIGCONT)
    expect(page.locator("#gds-state .badge")).to_have_text("running", timeout=15000)
    expect(page.locator("#link-state .badge")).to_have_text("connected")
    # Whether the GDS sent it or not, the history of the page says what the GDS has.
    sent = len(flown(gds)) - before
    assert sent in (0, 1)
    expect(page.locator("#command-history tbody tr")).to_have_count(len(flown(gds)))


def test_an_application_the_gds_started_that_ends_is_said_by_the_status_and_the_header(browser, groundkit_bin, dictionary, module_out):
    """`--app`: the application ends by itself, with a code and then by a signal. The GDS keeps running and says how."""
    for script, application, shown in (("exit 3", {"state": "ended", "exit_code": 3, "signal": None}, "application ended (exit code 3)"),
                                       ("kill -SEGV $$", {"state": "ended", "exit_code": None, "signal": 11}, "application ended (signal 11)")):
        out = f"{module_out}/app-{application['signal'] or 'code'}"
        os.makedirs(out)
        # It waits to be let go, so that it is seen running first.
        with open(f"{out}/app.sh", "w") as file:
            file.write(f"#!/bin/sh\nuntil [ -e {out}/go ]; do sleep 0.05; done\n{script}\n")
        os.chmod(f"{out}/app.sh", 0o755)
        gds = Gds(groundkit_bin, out, "--app", f"{out}/app.sh", dictionary=dictionary)
        try:
            assert gds.client.status()["application"] == {"state": "running", "exit_code": None, "signal": None}
            page = open_page(browser, gds.url, [])
            expect(page.locator("#link-state .badge")).to_have_text("disconnected")
            expect(page.locator("#app-state")).to_have_text("")
            open(f"{out}/go", "w").close()
            wait_for("the end of the application in the status", lambda: gds.client.status()["application"] == application)
            expect(page.locator("#link-state")).to_have_text(f"Link disconnected {shown}", timeout=10000)
            page.context.close()
        finally:
            gds.stop()


def test_a_gds_that_only_serves_a_database_has_no_live_run_and_sends_nothing(browser, gds, groundkit_bin, module_out):
    """Under `--replay` the last run was labelled `(live)`, and Send Command and Uplink looked available."""
    gds.stop()
    replay = Gds(groundkit_bin, f"{module_out}/replay", "--replay", f"{module_out}/operator.db")
    try:
        problems = []
        page = open_page(browser, replay.url, problems)
        labels = [label.strip() for label in page.locator("#run-select option").all_text_contents()]
        assert labels and not any("(live)" in label for label in labels), labels
        expect(page.locator("#stored-run")).to_be_visible()
        show(page, "commands")
        choose(page, NO_OP)
        expect(page.locator("#command-send")).to_be_disabled()
        expect(page.locator("#tabs button", has_text="Uplink")).to_have_class(re.compile("unavailable"))
        # Its runs are read as stored runs: the events of the first are listed.
        page.select_option("#run-select", "1")
        page.wait_for_selector("body[data-ready=true]")
        show(page, "events")
        expect(page.locator("#events-table tbody tr").first).to_be_visible()
        page.context.close()
        assert not problems, problems
    finally:
        replay.stop()
        gds.start()


def test_a_gds_that_only_serves_a_database_names_no_live_run_to_choose(browser, gds, groundkit_bin, module_out):
    """Under `--replay` an unavailable tab said to choose the live run, and Advanced gave a live run."""
    gds.stop()
    replay = Gds(groundkit_bin, f"{module_out}/replay-text", "--replay", f"{module_out}/operator.db")
    try:
        problems = []
        page = open_page(browser, replay.url, problems)
        page.locator("#tabs button", has_text="Uplink").click()
        panel = page.locator("[data-unavailable]")
        expect(panel).to_contain_text("Not available while a stored run is shown")
        expect(panel).to_contain_text("this GDS only serves a database (--replay) and has no live run")
        expect(panel).not_to_contain_text("Choose the live run")
        show(page, "advanced")
        expect(page.locator("#advanced-link [data-field=live-run]")).to_have_text("none (--replay)")
        page.context.close()
        assert not problems, problems
    finally:
        replay.stop()
        gds.start()


def test_the_restart_is_said_once_and_not_over_a_run_chosen_later_or_in_a_new_window(page, gds):
    """The notice stayed until dismissed: over a stored run chosen after it, after a reload, in a new window."""
    gds.stop()
    gds.start()
    expect(page.locator("#notice")).to_contain_text("The page now shows the new live run", timeout=30000)
    page.wait_for_selector("body[data-ready=true]")
    with page.expect_popup() as opened:
        page.click("#new-window")
    window = opened.value
    window.wait_for_selector("body[data-ready=true]")
    expect(window.locator("#notice")).to_be_hidden()
    window.close()
    page.select_option("#run-select", "1")
    expect(page.locator("#stored-run")).to_be_visible()
    page.wait_for_selector("body[data-ready=true]")
    expect(page.locator("#notice")).to_be_hidden()



def test_the_restart_notice_names_the_run_that_is_over_by_the_time_it_started(page, gds):
    """It said `run 1 is over` and no more: without `--database` the new live run is run 1 as well."""
    was = gds.client.status()
    over = f"run {was['run']}, started {was['started'][:19].replace('T', ' ')}, is over"
    gds.stop()
    gds.start()
    expect(page.locator("#notice")).to_contain_text("The GDS was restarted: " + over, timeout=30000)
    page.wait_for_selector("body[data-ready=true]")
    assert gds.client.status()["started"] != was["started"]


def test_a_gap_of_storage_is_no_row_of_a_tab(browser, groundkit_bin, ref_bin, dictionary, module_out):
    """Another program holds the database longer than a commit waits, then lets go: a stream of one kind carries the gap
    to who reads from before it (STO-9). No tab takes it for a record of the kind it asked."""
    out = f"{module_out}/gap"
    database = f"{out}/operator.db"
    with with_ref(groundkit_bin, ref_bin, dictionary, out, "--database", database) as gds:
        run(gds, NO_OP)
        holder = sqlite3.connect(database, isolation_level=None)
        holder.execute("BEGIN IMMEDIATE")
        wait_for("storage reported as failed", lambda: gds.client.status()["storage"]["state"].startswith("failed"))
        # Events that are delivered and not stored: the gap is about them.
        with gds.client.stream(EVENT) as live:
            gds.send(NO_OP)
            lost = next(int(r["seq"]) for r in live if r["body"]["name"].endswith("OpCodeCompleted"))
        holder.execute("ROLLBACK")
        holder.close()
        gap = wait_for("the gap stored", lambda: [
            r for r in gds.records("gds.storage_gap") if int(r["body"]["last_seq"]) >= lost])[0]
        # No stored event, command or product follows what was lost: the stream a tab opens after its
        # history sends the gap.
        first = int(gap["body"]["first_seq"])
        assert all(int(r["seq"]) < first for kind in (EVENT, COMMAND, PRODUCT) for r in gds.records(kind))
        problems = []
        page = open_page(browser, gds.url, problems)
        try:
            show(page, "events")
            page.wait_for_function("() => document.querySelector('events-tab').dataset.history === 'loaded'")
            show(page, "commands")
            page.wait_for_function("() => document.querySelector('commands-tab').dataset.history === 'loaded'")
            show(page, "data-products")
            # Records after the gap, live: when a tab shows one, it has received the gap before it.
            gds.downlink_data_product()
            event = run(gds, NO_OP)
            command = gds.records(COMMAND)[-1]["seq"]
            expect(page.locator("#products-table tbody tr")).to_have_count(1, timeout=30000)
            show(page, "events")
            page.wait_for_selector(f"#events-table tbody tr[data-row='{event}']")
            shown = rows(page, "#events-table")
            assert all(row["name"] for row in shown), [row for row in shown if not row["name"]]
            show(page, "commands")
            page.wait_for_selector(f"#command-history tbody tr[data-row='{command}']")
            sent = page.eval_on_selector_all("#command-history tbody tr", "all => all.map((row) => row.dataset.row)")
            assert sorted(sent, key=int) == [r["seq"] for r in gds.records(COMMAND)], "a row that is no command"
            assert page.locator(".error-panel").count() == 0, page.locator(".error-panel").first.inner_text()
            assert not problems, problems
        finally:
            page.context.close()
