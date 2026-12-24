"""The Uplink and Downlink tabs, with Ref on the other side."""
import csv
import os
import re
import shutil
from datetime import datetime
from email.utils import parsedate_to_datetime

import pytest
from playwright.sync_api import expect

from conftest import DOWN_SOURCE, with_ref
from lib.gds import EVENT
from lib.process import wait_for
from pages import SORTED, nothing_injected, open_page, show

CONTENT = bytes(range(256)) * 9 + b"the end"
# A time as the Python GDS page writes it: "Sat, 21 Nov 2026 22:53:23 GMT".
HTTP_DATE = re.compile(r"^(Mon|Tue|Wed|Thu|Fri|Sat|Sun), \d{2} [A-Z][a-z]{2} \d{4} \d{2}:\d{2}:\d{2} GMT$")


@pytest.fixture
def gds(groundkit_bin, ref_bin, dictionary, out):
    """A GDS and a Ref for each test: the tables hold the files of that test only."""
    with with_ref(groundkit_bin, ref_bin, dictionary, out) as gds:
        with open(f"{gds.out}/up.bin", "wb") as file:
            file.write(CONTENT)
        yield gds


@pytest.fixture
def uplink(page):
    show(page, "uplink")
    uplink = page.locator("groundkit-uplink")
    expect(uplink).to_contain_text("link: connected")
    return uplink


def payload(name):
    """A file chosen in the page, with a name the file system of this machine may not take."""
    return {"name": name, "mimeType": "application/octet-stream", "buffer": CONTENT}


def begin(uplink, *files, directory=None):
    """Choose files in the page and press Begin Uplink."""
    if directory is not None:
        uplink.locator("#directory").fill(directory)
    uplink.locator("#files").set_input_files(list(files))
    uplink.get_by_role("button", name="Begin Uplink").click()


def finished(uplink, name):
    """The row of a file, once it is finished."""
    row = uplink.locator("tr", has_text=name)
    expect(row).to_contain_text("finished", timeout=30000)
    return row


def on_ref(gds, name):
    """Ref wrote the file with the bytes that were chosen."""
    def same():
        with open(f"{gds.ref_dir}/{name}", "rb") as file:
            return file.read() == CONTENT
    wait_for(f"Ref received {name}", same)


def destinations(uplink):
    """The Destination cells of the table, in its order: what a check waits for after a filter or a sort."""
    return uplink.locator("tr:has(td) td:nth-child(4)")


def test_a_chosen_file_waits_until_begin_uplink_and_its_packets_can_be_selected(page, gds, uplink):
    """As the Python GDS page: a chosen file waits as NOT STARTED with the Destination Folder text of the moment
    it was added, `0%`, and `Unpause` as long as the GDS has no file."""
    posts = []
    page.on("request", lambda request: posts.append(request.url) if request.method == "POST" else None)
    uplink.locator("#directory").fill(" some/dir ")
    uplink.locator("#files").set_input_files(f"{gds.out}/up.bin")
    expect(uplink.locator("tr.staged", has_text="up.bin")).to_contain_text("NOT STARTED")
    assert uplink.locator("th").all_text_contents() == [
        "Start Time", "End Time", "Source", "Destination", "State", "Control", "Progress"]
    staged_cells = [c.strip() for c in uplink.locator("tr.staged td").all_text_contents()]
    assert [" ".join(c.split()) for c in staged_cells] == [
        "", "", "up.bin", "some/dir", "NOT STARTED", "Remove Select Packets", "0%"], staged_cells
    # "Select Packets", as the Python page: a list of packet numbers from 1, with its message for anything else.
    uplink.locator("tr.staged .select-packets").click()
    expect(uplink.locator("#packet-selection h3")).to_have_text("Uplink File Packet List")
    uplink.locator("#packetList").fill("1, 0")
    expect(uplink.locator("#packet-selection .error-text")).to_have_text("Specify packet numbers as comma-separated list")
    assert uplink.locator("#packets-save").is_disabled()
    uplink.locator("#packetList").fill("2, 1")
    uplink.locator("#packets-save").click()
    expect(uplink.locator("tr.staged td").nth(2)).to_have_text("up.bin [2, 1]")
    uplink.locator("tr.staged .select-packets").click()
    uplink.locator("#packetList").fill("")
    uplink.locator("#packets-save").click()
    expect(uplink.locator("tr.staged td").nth(2)).to_have_text("up.bin")
    # The queue runs, though it is empty: the button offers what can be done, to pause it.
    expect(uplink.locator(".toolbar", has_text="Queue: running")).to_be_visible()
    assert uplink.locator("#unpause").count() == 0 and uplink.locator("#pause").count() == 1
    uplink.locator("#directory").fill("")
    assert not posts and gds.client.get("files/uplink")["files"] == [] and not os.path.exists(f"{gds.ref_dir}/up.bin")
    uplink.locator("tr.staged").get_by_role("button", name="Remove").click()
    expect(uplink.locator("tr.staged")).to_have_count(0)


def test_a_chosen_file_is_exported_and_filtered_with_the_progress_its_row_shows(page, gds, uplink):
    uplink.locator("#files").set_input_files([payload("waits.bin")])
    row = uplink.locator("tr.staged")
    expect(row.locator("td").last).to_have_text("0%")
    with page.expect_download() as download:
        page.click("#uplink-export")
    with open(download.value.path(), newline="") as file:
        exported = [line for line in csv.reader(file) if "waits.bin" in line]
    assert [line[-2:] for line in exported] == [["NOT STARTED", "0%"]], exported
    page.fill("#uplink-filter", "100%")
    expect(row).to_have_count(0)
    page.fill("#uplink-filter", "0%")
    expect(row).to_have_count(1)


def test_the_progress_of_an_uplink_is_exported_as_its_row_shows_it(page, gds, uplink):
    """The file held `100%` where the row reads `11 / 11 bytes (100%)`."""
    uplink.locator("#files").set_input_files(f"{gds.out}/up.bin")
    uplink.get_by_role("button", name="Begin Uplink").click()
    row = finished(uplink, "up.bin")
    shown = f"{len(CONTENT)} / {len(CONTENT)} bytes (100%)"
    expect(row.locator("td").last).to_have_text(shown)
    with page.expect_download() as download:
        page.click("#uplink-export")
    with open(download.value.path(), newline="") as file:
        exported = [line for line in csv.reader(file) if "up.bin" in " ".join(line)]
    assert [line[-1] for line in exported] == [shown], exported


def test_the_seconds_between_packets_are_those_of_the_gds_until_another_number_is_typed(page, gds, uplink):
    field = uplink.get_by_label("Seconds between packets")
    expect(field).to_have_value("0.05")  # of the GDS, as given
    asked = []
    page.on("request", lambda request: asked.append(request.url) if request.method == "POST" else None)
    for wrong in ("-1", "x", "61", "1e3"):
        field.fill(wrong)
        expect(uplink.locator("#cooldown-error")).to_have_text("Seconds between packets: a number from 0 to 60")
        assert field.get_attribute("aria-invalid") == "true" and "invalid" in field.get_attribute("class")
    uplink.locator("#files").set_input_files(f"{gds.out}/up.bin")
    uplink.get_by_role("button", name="Begin Uplink").click()
    expect(uplink.locator("tr.staged", has_text="up.bin")).to_have_count(1)
    assert not asked, "a file was sent with a pause that is no number of seconds"
    # By the keyboard alone: the number, then Begin Uplink.
    field.focus()
    page.keyboard.press("Control+a")
    page.keyboard.type("0.2")
    expect(uplink.locator("#cooldown-error")).to_have_text("")
    uplink.get_by_role("button", name="Begin Uplink").focus()
    page.keyboard.press("Enter")
    finished(uplink, "up.bin")
    assert [url for url in asked if "files/uplink?" in url and "cooldown=0.2" in url], asked
    expect(field).to_have_value("0.2")  # kept for the next file
    # Ten packets of 256 bytes, 0.2 s apart: 2 s, where the pause of the GDS takes 0.5.
    entry = next(t for t in gds.client.get("files/uplink")["files"] if t["name"] == "up.bin")
    started, ended = (datetime.fromisoformat(entry[key].replace("Z", "+00:00")) for key in ("started", "ended"))
    assert (ended - started).total_seconds() > 1.5, entry
    # Emptied: the upload names no pause and takes the one of the GDS.
    field.fill("")
    del asked[:]
    begin(uplink, f"{gds.out}/up.bin")
    wait_for("the second upload", lambda: [url for url in asked if "files/uplink?" in url])
    assert "cooldown" not in asked[0], asked


def test_a_file_is_sent_at_once_and_ref_writes_the_same_bytes(page, gds, uplink):
    uplink.locator("#files").set_input_files(f"{gds.out}/up.bin")
    expect(uplink.locator("#cancel-packet")).to_be_enabled()
    uplink.get_by_role("button", name="Begin Uplink").click()
    # As the Python page: "Send Cancel Packet" is disabled while a file is being sent.
    expect(uplink.locator("#cancel-packet")).to_be_disabled(timeout=10000)
    expect(uplink.locator("tr", has_text="up.bin")).to_contain_text("finished", timeout=30000)
    expect(uplink.locator("#cancel-packet")).to_be_enabled()
    expect(uplink.locator("tr.staged")).to_have_count(0)
    expect(uplink.locator("tr", has_text="up.bin")).to_contain_text(f"{len(CONTENT)} / {len(CONTENT)} bytes")
    expect(uplink.locator("#pause")).to_have_count(1)
    on_ref(gds, "up.bin")
    # The name alone without a directory.
    cells = uplink.locator("tr", has_text="up.bin").locator("td").all_text_contents()
    HTTP_DATE = re.compile(r"^(Mon|Tue|Wed|Thu|Fri|Sat|Sun), \d{2} [A-Z][a-z]{2} \d{4} \d{2}:\d{2}:\d{2} GMT$")
    assert HTTP_DATE.match(cells[0]) and HTTP_DATE.match(cells[1]), cells
    assert parsedate_to_datetime(cells[0]) <= parsedate_to_datetime(cells[1]), cells
    assert cells[3] == "up.bin", cells


def test_the_destination_is_the_folder_joined_to_the_name_and_the_table_filters_and_sorts(page, gds, uplink):
    """What the Python page shows and Ref receives for each text of its Destination Folder field
    (`os.path.join` in its uplinker)."""
    begin(uplink, f"{gds.out}/up.bin")
    finished(uplink, "up.bin")
    os.makedirs(f"{gds.ref_dir}/dir", exist_ok=True)
    joined = [(".", "./"), ("dir", "dir/"), ("dir/", "dir/"), ("dir//", "dir//"), ("./dir", "./dir/"), ("", "")]
    for index, (directory, prefix) in enumerate(joined):
        name = f"up{index + 2}.bin"
        shutil.copy(f"{gds.out}/up.bin", f"{gds.out}/{name}")
        uplink.locator("#directory").fill(directory)
        uplink.locator("#files").set_input_files(f"{gds.out}/{name}")
        uplink.get_by_role("button", name="Begin Uplink").click()
        expect(uplink.locator("tr", has_text=name)).to_contain_text("finished", timeout=30000)
        assert uplink.locator("tr", has_text=name).locator("td").all_text_contents()[3] == prefix + name, directory
        wait_for(f"Ref received {prefix}{name}", lambda: any(
            r["body"]["display_text"] == f"Received file {prefix}{name}"
            for r in gds.records(EVENT)))
    uplink.locator("#directory").fill("")
    # Newest first, as the Python page (its list is the uplinked files reversed).
    order = ["up7.bin", "./dir/up6.bin", "dir//up5.bin", "dir/up4.bin", "dir/up3.bin", "./up2.bin", "up.bin"]
    expect(destinations(uplink)).to_have_text(order)
    uplink.locator("#uplink-filter").fill("DIR/")
    expect(destinations(uplink)).to_have_text(["./dir/up6.bin", "dir//up5.bin", "dir/up4.bin", "dir/up3.bin"])
    uplink.locator("#uplink-filter").fill("")
    uplink.locator("th", has_text="Destination").click()
    ascending = page.evaluate("(texts) => texts.sort((a, b) => a.localeCompare(b, undefined, { numeric: true }))", order)
    assert ascending != order, ascending
    expect(destinations(uplink)).to_have_text(ascending)
    uplink.locator("th", has_text="Destination").click()
    expect(destinations(uplink)).to_have_text(ascending[::-1])
    uplink.locator("th", has_text="Destination").click()
    expect(destinations(uplink)).to_have_text(order)


def test_each_staged_file_goes_to_the_folder_its_row_shows(page, gds, uplink):
    """Two files added under two Destination Folder texts, and a third text typed after them."""
    for directory, name in (("dir-a", "one.bin"), ("dir-b", "two.bin")):
        os.makedirs(f"{gds.ref_dir}/{directory}")
        uplink.locator("#directory").fill(directory)
        uplink.locator("#files").set_input_files([payload(name)])
    uplink.locator("#directory").fill("dir-c")
    expect(uplink.locator("tr.staged td:nth-child(4)")).to_have_text(["dir-a", "dir-b"])
    uplink.get_by_role("button", name="Begin Uplink").click()
    for name in ("dir-a/one.bin", "dir-b/two.bin"):
        finished(uplink, name)
        on_ref(gds, name)
    assert sorted(t["destination"] for t in gds.client.get("files/uplink")["files"]) == ["dir-a/one.bin", "dir-b/two.bin"]


def test_begin_uplink_pressed_twice_uplinks_each_file_once(page, gds, uplink):
    uplink.locator("#files").set_input_files([payload("twice.bin"), payload("after.bin")])
    uplink.get_by_role("button", name="Begin Uplink").dblclick()
    # The last file staged is in the queue: nothing more is posted after it.
    finished(uplink, "after.bin")
    expect(uplink.locator("tr.staged")).to_have_count(0)
    assert sorted(t["destination"] for t in gds.client.get("files/uplink")["files"]) == ["after.bin", "twice.bin"]


def test_a_name_with_a_space_or_outside_ascii_is_sent_as_given(page, gds, uplink):
    """Outside ASCII: a notice; a space: none. Ref cuts the name in its event at 40 bytes, here inside a
    character: the event is shown with the replacement character."""
    spaced, accented = "n9 space.txt", "n9-ab" + "\u00e9" * 30 + ".bin"
    for name in (spaced, accented):
        shutil.copy(f"{gds.out}/up.bin", f"{gds.out}/{name}")
        uplink.locator("#files").set_input_files(f"{gds.out}/{name}")
        uplink.get_by_role("button", name="Begin Uplink").click()
        expect(uplink.locator("tr", has_text=name)).to_contain_text("finished", timeout=30000)
        assert uplink.locator("tr", has_text=name).locator("td").all_text_contents()[3] == name
        expect(uplink.locator(".uplink-notice")).to_have_count(0 if name == spaced else 1)
        assert open(f"{gds.ref_dir}/{name}", "rb").read() == CONTENT
    expect(uplink.locator(".uplink-notice")).to_contain_text("outside ASCII")
    show(page, "events")
    expect(page.locator("events-tab")).to_contain_text("Received file n9-ab" + "\u00e9" * 17 + "\ufffd")


def test_markup_in_a_file_name_is_shown_as_text(page, gds, uplink):
    """Staged, in the queue, and in the event of Ref."""
    name = "<img src=x onerror=injected=1><b>x.bin"
    shutil.copy(f"{gds.out}/up.bin", f"{gds.out}/{name}")
    uplink.locator("#files").set_input_files(f"{gds.out}/{name}")
    expect(uplink.locator("tr.staged")).to_contain_text(name)
    uplink.get_by_role("button", name="Begin Uplink").click()
    expect(uplink.locator("tr", has_text=name)).to_contain_text("finished", timeout=30000)
    assert uplink.locator("tr", has_text=name).locator("td").all_text_contents()[3] == name
    assert open(f"{gds.ref_dir}/{name}", "rb").read() == CONTENT
    show(page, "events")
    expect(page.locator("events-tab")).to_contain_text(f"Received file {name}")
    show(page, "uplink")
    nothing_injected(page)


def test_a_refused_file_is_named_with_its_reason_and_the_others_are_sent(page, gds, uplink):
    """One selection of `..`, good1.txt, good2.txt. A second Begin Uplink posts nothing."""
    uplink.locator("#files").set_input_files([payload(".."), payload("good1.txt"), payload("good2.txt")])
    expect(uplink.locator("tr.staged")).to_have_count(3)
    posts = []
    page.on("request", lambda request: posts.append(request.url) if "/files/uplink?" in request.url else None)
    uplink.get_by_role("button", name="Begin Uplink").click()
    for name in ("good1.txt", "good2.txt"):
        expect(uplink.locator("tr", has_text=name)).to_contain_text("finished", timeout=30000)
        wait_for(f"Ref received {name}", lambda: open(f"{gds.ref_dir}/{name}", "rb").read() == CONTENT)
    expect(uplink.locator("tr.staged")).to_have_count(0)
    expect(uplink.locator(".uplink-refused")).to_have_count(1)
    refusal = uplink.locator(".uplink-refused").text_content()
    assert "REFUSED" in refusal and '".."' in refusal and "not a usable file name" in refusal, refusal
    # Nothing is staged: Begin Uplink posts nothing. The file sent after it is the fourth request.
    uplink.get_by_role("button", name="Begin Uplink").click()
    uplink.locator(".uplink-refused button").click()
    expect(uplink.locator(".uplink-refused")).to_have_count(0)
    # A backslash is part of the file name, not a separator (the Python page writes `ab.bin`).
    uplink.locator("#files").set_input_files([payload("a\\b.bin")])
    expect(uplink.locator("tr.staged")).to_contain_text("a\\b.bin")
    uplink.get_by_role("button", name="Begin Uplink").click()
    expect(uplink.locator("tr", has_text="a\\b.bin")).to_contain_text("finished", timeout=30000)
    wait_for("Ref received a\\b.bin", lambda: open(f"{gds.ref_dir}/a\\b.bin", "rb").read() == CONTENT)
    assert not os.path.exists(f"{gds.ref_dir}/b.bin") and not os.path.exists(f"{gds.ref_dir}/ab.bin")
    assert len(posts) == 4, posts


def test_a_failed_file_leaves_its_controls_and_its_progress_in_the_window(page, gds, uplink):
    """The reason of a failure is a sentence of the flight software: it wraps, each state stays whole on one line, and
    the table stays as wide as the tab, with a finished and a staged file beside the failed one."""
    page.set_viewport_size({"width": 1200, "height": 850})
    begin(uplink, f"{gds.out}/up.bin")
    finished(uplink, "up.bin")
    begin(uplink, payload("lost.bin"), directory="/no/such/folder")
    expect(uplink.locator("tr", has_text="lost.bin")).to_contain_text("failed: the flight software reported", timeout=30000)
    uplink.locator("#files").set_input_files([payload("staged.bin")])
    expect(uplink.locator("tr.staged")).to_have_count(1)
    measured = uplink.locator("#uplink-table tbody").evaluate("""body => [...body.rows].map((row) => {
        const state = row.querySelector("td[data-col=state] span");
        return [state.textContent, state.getClientRects().length, row.querySelector("td[data-col=progress]").getBoundingClientRect().right];
    })""")
    assert [(state, lines) for state, lines, _ in measured] == [("NOT STARTED", 1), ("failed", 1), ("finished", 1)]
    assert all(edge <= 1200 for _, _, edge in measured), measured


def test_the_files_of_the_queue_begin_one_after_the_other(page, gds, uplink):
    """As the Python GDS: the start time is when the file begins, the end time when its end packet is sent, and
    the next file begins at once."""
    begin(uplink, f"{gds.out}/up.bin")
    finished(uplink, "up.bin")
    queued = ["queued1.bin", "queued2.bin", "queued3.bin"]
    for name in queued:
        shutil.copy(f"{gds.out}/up.bin", f"{gds.out}/{name}")
    uplink.locator("#files").set_input_files([f"{gds.out}/{name}" for name in queued])
    uplink.get_by_role("button", name="Begin Uplink").click()
    for name in queued:
        expect(uplink.locator("tr", has_text=name)).to_contain_text("finished", timeout=30000)
    times = [[parsedate_to_datetime(text) for text in uplink.locator("tr", has_text=name).locator("td").all_text_contents()[:2]]
             for name in queued]
    for (_, ended), (started, _) in zip(times, times[1:]):
        assert 0 <= (started - ended).total_seconds() <= 1, times
    for name in queued:
        wait_for(f"Ref received {name}", lambda: open(f"{gds.ref_dir}/{name}", "rb").read() == CONTENT)
    uplink.locator("th", has_text="Start Time").click()
    # In the order they began, also those that began within one second, which the text shown cannot tell apart.
    expect(destinations(uplink)).to_have_text(["up.bin", *queued])
    uplink.locator("th", has_text="Start Time").click()
    uplink.locator("th", has_text="Start Time").click()


def test_with_cfdp_the_tab_offers_neither_the_packets_nor_the_cancel_packet(browser, groundkit_bin, ref_cfdp_bin, dictionary_cfdp, out):
    """The GDS refuses both with CFDP: a staged file has Remove alone, and the toolbar no cancel packet."""
    with with_ref(groundkit_bin, ref_cfdp_bin, dictionary_cfdp, out, "--files-protocol", "cfdp") as gds:
        problems = []
        page = open_page(browser, gds.url, problems)
        show(page, "uplink")
        uplink = page.locator("groundkit-uplink")
        expect(uplink).to_contain_text("link: connected")
        uplink.locator("#files").set_input_files([payload("up.bin")])
        expect(uplink.locator("tr", has_text="up.bin").get_by_role("button")).to_have_text(["Remove"])
        expect(uplink.locator("#pause")).to_be_visible()
        expect(uplink.get_by_role("button", name="Send Cancel Packet")).to_have_count(0)
        page.context.close()
        assert not problems, problems


@pytest.fixture
def downlink(page, gds):
    show(page, "downlink")
    downlink = page.locator("groundkit-downlink")
    gds.send("FileHandling.fileDownlink.SendFile", "down-source.bin", "down.bin")
    expect(downlink.locator("tr", has_text="down.bin").first).to_contain_text("finished", timeout=30000)
    return downlink


def test_a_file_ref_sends_is_listed_and_downloads_as_ref_sent_it(page, downlink):
    # One link in the Control column of the row, as the Python page, and one in the table of files.
    # One link in the Control column of the row, as the Python page, and one in the table of files.
    expect(downlink.locator("a[download='down.bin']")).to_have_count(2)
    assert downlink.locator("table").first.locator("th").all_text_contents() == [
        "Start Time", "End Time", "Source", "Destination", "State", "Control", "Progress", "Problems"]
    with page.expect_download() as download:
        downlink.locator("tr", has_text="down.bin").first.locator("td").nth(5).locator("a").click()
    assert open(download.value.path(), "rb").read() == DOWN_SOURCE


def test_a_part_of_a_file_ends_as_finished_and_the_table_filters_and_sorts(page, gds, downlink):
    """Finished with its percentage and no problem counted, as on the Python GDS page."""
    gds.send("FileHandling.fileDownlink.SendPartial", "down-source.bin", "part.bin", 100, 500)
    expect(downlink.locator("tr", has_text="part.bin").first).to_contain_text("finished", timeout=30000)
    part = downlink.locator("tr", has_text="part.bin").first.locator("td").all_text_contents()
    assert HTTP_DATE.match(part[0]) and HTTP_DATE.match(part[1]) and part[4] == "finished" and part[5] == "Download" and part[7] == "", part
    assert re.search(r"\(\d+%\)", part[6]) and "(100%)" not in part[6], part
    sources = downlink.locator("#downlink-table tr:has(td) td:nth-child(3)")
    listed = sources.all_text_contents()
    kept = [text for text in downlink.locator("#downlink-table tr:has(td)").all_text_contents() if "part" in text]
    downlink.locator("#downlink-filter").fill("part")
    expect(downlink.locator("#downlink-table tr:has(td)")).to_have_text([re.compile("part")] * len(kept))
    assert kept and len(kept) < len(listed), listed
    downlink.locator("#downlink-filter").fill("")
    downlink.locator("#downlink-table th", has_text="Source").click()
    expect(sources).to_have_text(page.evaluate(SORTED, listed))
    for _ in range(2):
        downlink.locator("#downlink-table th", has_text="Source").click()
    expect(sources).to_have_text(listed)


def test_the_error_of_a_failed_read_leaves_the_tab_when_the_next_read_works(page, gds):
    failed = []

    def once(route):
        if failed:
            route.continue_()
        else:
            failed.append(route.request.url)
            route.fulfill(status=422, content_type="application/json", body='{"error":{"code":"invalid","message":"try later"}}')
    page.route("**/api/v1/files/downlink", once)
    show(page, "downlink")
    error = page.locator("groundkit-downlink .error-text")
    expect(error).to_have_text("try later")
    # The tab reads again every two seconds: a read that works.
    with page.expect_response(lambda response: response.url.endswith("/api/v1/files/downlink") and response.ok):
        pass
    expect(error).to_have_text("")
