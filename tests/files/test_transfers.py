"""File uplink and downlink of `fprime-gk` against Ref: what needs flight software that answers.

The routes alone (names refused, packets that are wrong, cancel, pause, a list of packets) are tested in
`plugins/files/tests/routes.rs` without Ref.
"""
import base64
import concurrent.futures
import json
import os
import socket
import time
import re

import pytest

from fprime_groundkit import ApiError, TestApi
import lib.gds
from lib import wire
from lib.gds import EVENT, Gds, start_ref
from lib.process import stop, wait_for
from transfers import (DOWN_SIZE, content, digest, downlinked, file_packets, files_gds, finished, prepare, read, upload,
                       uplink, write)

UPLINKS = [("up.bin", 100_001), ("one.bin", 1), ("empty.bin", 0)]


@pytest.fixture(scope="module")
def gds(groundkit_bin, ref_bin, dictionary, module_out):
    with files_gds(groundkit_bin, ref_bin, dictionary, module_out) as gds:
        yield gds
        gds.healthy()


def test_a_file_given_before_the_link_is_sent_once_ref_connects(groundkit_bin, ref_bin, dictionary, out):
    """The queue runs from the start; resume is refused while the link is not connected."""
    prepare(out)
    gds = Gds(groundkit_bin, out, "--files-directory", f"{out}/store", dictionary=dictionary)
    ref = None
    try:
        queue = gds.client.get("files/uplink")
        assert not queue["paused"] and queue["link"] != "connected", queue
        assert gds.cli("files", "queue").stdout.splitlines()[0] == f"queue: running, link: {queue['link']}, last received: never"
        with pytest.raises(ApiError) as refused:
            gds.client.post("files/uplink/resume", {})
        assert refused.value.status == 503, "resume must be refused without a link"
        write(f"{out}/local/early.bin", content("early.bin", 700))
        upload(gds, "local/early.bin", "--destination", "early.bin")
        assert uplink(gds, "early.bin")["state"] == "queued"
        ref = start_ref(ref_bin, gds)
        finished(gds, "early.bin", 30)
        assert read(f"{out}/early.bin") == content("early.bin", 700)
        assert not gds.client.get("files/uplink")["paused"]
        gds.healthy()
    finally:
        if ref:
            stop(ref)
        gds.stop()


def test_files_queued_while_paused_are_sent_in_order_and_reach_ref_whole(gds):
    gds.cli("files", "pause")
    # A file that is not there: refused on the error output, the line of `fprime-cli file-uplink`.
    missing = gds.cli("files", "upload", "local/none.bin", "-d", "none.bin", "--no-wait", check=False)
    assert (missing.returncode, missing.stdout, missing.stderr) == (1, "", "Error: File not found at local/none.bin\n")
    # No destination: a wrong usage, as for `file-uplink`.
    bare = gds.cli("files", "upload", "local/none.bin", "--no-wait", check=False)
    assert (bare.returncode, bare.stdout) == (2, "") and "--destination <destination>" in bare.stderr, bare
    before = len(file_packets(gds))
    for name, size in UPLINKS:
        write(f"{gds.out}/local/{name}", content(name, size))
        upload(gds, f"local/{name}", "--destination", name)
    names = [name for name, _ in UPLINKS]
    assert [f["state"] for f in gds.client.get("files/uplink")["files"] if f["name"] in names] == ["queued"] * len(UPLINKS)
    shown = gds.cli("files", "queue").stdout.splitlines()[0]
    last = re.fullmatch(r"queue: paused, link: connected, last received: (\S+)", shown)
    assert last and last[1] <= gds.client.status()["link"]["last_received"], shown
    gds.cli("files", "resume")
    for name, size in UPLINKS:
        done = finished(gds, name)
        assert done["done"] == done["size"] == size, done
        assert digest(read(f"{gds.out}/{name}")) == digest(content(name, size)), name
    # The source path of each start packet is <uplink directory>/<name>, in the order queued.
    starts = [p for p in file_packets(gds)[before:] if p[2] == 0]
    assert [p[12:12 + p[11]].decode() for p in starts] == [f"{gds.store}/uplink/{name}" for name in names]


def test_the_python_client_waits_for_a_second_downlink_of_the_same_name(gds):
    """The GDS replaces no file: the second one is stored as `twice.bin.1`, and is what the second wait returns."""
    with TestApi(gds.url) as api:
        gds.send("FileHandling.fileDownlink.SendFile", "down-source.bin", "twice.bin")
        assert api.await_file_downlink("twice.bin", timeout=60) == content("down", DOWN_SIZE)
        gds.send("FileHandling.fileDownlink.SendPartial", "down-source.bin", "twice.bin", 0, DOWN_SIZE // 4)
        assert api.await_file_downlink("twice.bin", timeout=60) == read(f"{gds.store}/downlink/twice.bin.1")
    assert read(f"{gds.store}/downlink/twice.bin.1")[:DOWN_SIZE // 4] == content("down", DOWN_SIZE)[:DOWN_SIZE // 4]
    assert read(f"{gds.store}/downlink/twice.bin.1") != read(f"{gds.store}/downlink/twice.bin")


def test_the_python_client_returns_the_end_of_its_own_uplink(gds):
    """Ref receives the file queued before the awaited one, and cannot open the destination of the awaited one."""
    write(f"{gds.out}/local/before.bin", content("before.bin", 15_000))
    write(f"{gds.out}/local/own.bin", content("own.bin", 3000))
    with TestApi(gds.url) as api:
        api.uplink_file(f"{gds.out}/local/before.bin", "before.bin")
        assert api.uplink_file_and_await_completion(f"{gds.out}/local/own.bin", "nodir/own.bin", timeout=60) is False
        api.assert_event("FileReceived", ["before.bin"])
        assert uplink(gds, "own.bin")["state"] == "failed"
        assert api.uplink_file_and_await_completion(f"{gds.out}/local/own.bin", "own.bin", timeout=60) is True
        api.assert_event("FileReceived", ["own.bin"])


def test_a_file_and_a_part_of_a_file_come_down_with_the_bytes_of_the_source(gds):
    gds.send("FileHandling.fileDownlink.SendFile", "down-source.bin", "down.bin")
    wait_for("the downlink of down.bin", lambda: downlinked(gds, "down.bin"), 60)
    assert read(f"{gds.store}/downlink/down.bin") == content("down", DOWN_SIZE)
    # A part of a file: the start packet announces the whole file. Finished, with the bytes received as the
    # progress, as the Python GDS shows it (FINISHED, 25%).
    gds.send("FileHandling.fileDownlink.SendPartial", "down-source.bin", "part.bin", 100, DOWN_SIZE // 4)
    part = wait_for("the downlink of part.bin", lambda: downlinked(gds, "part.bin"), 60)[-1]
    assert part["size"] == DOWN_SIZE and 0 < part["done"] < DOWN_SIZE and part["started"] <= part["ended"], part
    assert part["state"] == "finished" and part["problems"] == 0, part
    assert read(f"{gds.store}/downlink/part.bin")[100:] == content("down", DOWN_SIZE)[100:100 + DOWN_SIZE // 4]

    # The route and `fprime-gk files` give the same file.
    listing = gds.client.get("files/downlink")
    assert listing["directory"] == os.path.join(gds.store, "downlink")
    assert {f["name"]: f["size"] for f in listing["files"]}["down.bin"] == DOWN_SIZE
    assert gds.client.download("down.bin") == content("down", DOWN_SIZE)
    gds.cli("files", "download", "down.bin", "--output", "down-copy.bin")
    assert read(f"{gds.out}/down-copy.bin") == content("down", DOWN_SIZE)
    assert "down.bin" in gds.cli("files", "list").stdout


def test_files_list_waits_until_a_downlink_is_whole_on_the_ground(gds):
    """`fprime-gk files list --wait <name>` ends when the file is whole, which the wait of the command that
    started the downlink does not say; one that does not come ends at `--timeout`, with what was seen."""
    gds.send("FileHandling.fileDownlink.SendFile", "down-source.bin", "waited-down.bin")
    done = gds.cli("files", "list", "--wait", "waited-down.bin", "--timeout", "60")
    # Read at the return of the command: the file is there, whole.
    assert read(f"{gds.store}/downlink/waited-down.bin") == content("down", DOWN_SIZE)
    line = rf"down-\S+  finished  {DOWN_SIZE}/{DOWN_SIZE} bytes  down-source\.bin -> waited-down\.bin  waited-down\.bin\n"
    assert re.fullmatch(line, done.stdout) and done.stderr == "", (done.stdout, done.stderr)

    # A second downlink to the same name: the wait is for it, not for the one that had ended before the
    # command was sent and is still the latest listed when the wait begins.
    first = done.stdout.split()[0]
    gds.send("FileHandling.fileDownlink.SendFile", "down-source.bin", "waited-down.bin")
    again = gds.cli("files", "list", "--wait", "waited-down.bin", "--timeout", "60")
    # The file on the ground has another name, and the destination the flight software gave still names it.
    assert again.stdout.split()[0] != first and again.stdout.endswith("-> waited-down.bin  waited-down.bin.1\n"), (
        first,
        again.stdout,
    )
    assert " finished " in again.stdout and read(f"{gds.store}/downlink/waited-down.bin.1") == content("down", DOWN_SIZE)

    never = gds.cli("files", "list", "--wait", "never.bin", "--timeout", "0.5", check=False)
    said = "Error: the downlink of 'never.bin' did not end within 0.5 seconds: no downlink of this name has started\n"
    assert (never.returncode, never.stdout, never.stderr) == (1, "", said)
    usage = gds.cli("files", "list", "--timeout", "5", check=False)
    assert usage.returncode == 2 and "--wait" in usage.stderr, usage.stderr


def test_a_data_product_comes_down_identical_to_the_file_ref_wrote(gds):
    """dpCat sends it as ./DpCat/<file>: its name on the ground is DpCat_<file>, not a hidden file."""
    product = gds.downlink_data_product()
    name = "DpCat_" + product
    wait_for("the downlink of the data product", lambda: downlinked(gds, name), 60)
    assert read(f"{gds.store}/downlink/{name}") == read(f"{gds.out}/DpCat/{product}")


def test_the_sequence_count_of_file_packets_goes_on_from_both_directions(gds):
    """`Ref` keeps one count per application identifier for both directions: the count of a file packet sent up
    is the number of file packets that went up or down before it, and Ref reports one it does not expect."""
    gds.send("FileHandling.fileDownlink.SendFile", "down-source.bin", "counted.bin")
    wait_for("the downlink of counted.bin", lambda: downlinked(gds, "counted.bin"), 60)
    write(f"{gds.out}/local/after.bin", content("after.bin", 300))
    upload(gds, "local/after.bin", "--destination", "after.bin")
    finished(gds, "after.bin")
    size, down = wire.tm_frame_size(gds.command[gds.command.index("--dictionary") + 1]), 0
    for frame in wire.frames(bytes(gds.proxy.downlink), "ccsds", size):
        at = 6
        while at + 6 <= size - 2 and (apid := int.from_bytes(frame[at:at + 2], "big") & 0x7FF) != 0x7FF:
            down += apid == wire.FILE_PACKET
            at += 6 + int.from_bytes(frame[at + 4:at + 6], "big") + 1
    up = []
    for frame in wire.tc_frames(bytes(gds.proxy.uplink), gds.scid):
        data, at = frame[5:-2], 0
        while at + 6 <= len(data):
            if int.from_bytes(data[at:at + 2], "big") & 0x7FF == wire.FILE_PACKET:
                up.append(int.from_bytes(data[at + 2:at + 4], "big") & 0x3FFF)
            at += 6 + int.from_bytes(data[at + 4:at + 6], "big") + 1
    assert down > 0 and up[-1] == (len(up) - 1 + down) % 16384, (len(up), down, up[-1])
    with open(f"{gds.out}/ref.log", errors="replace") as file:
        assert "UnexpectedSequenceCount" not in file.read()


def test_file_uplink_prints_its_progress_once_a_second_into_a_pipe(gds):
    """The output of `file-uplink` that is not a terminal has at most one line of progress a second: a file of
    several seconds gave a line for each percentage, four a second."""
    write(f"{gds.out}/local/long.bin", content("long.bin", 16000))
    started = time.monotonic()
    done = gds.cli("file-uplink", "local/long.bin", "long.bin")
    seconds = time.monotonic() - started
    percentages = [int(p) for p in re.findall(r"Uplinking 'long\.bin': (\d+)%\n", done.stdout)]
    assert seconds > 2, f"the uplink took {seconds} s: too short to show anything"
    assert 2 <= len(percentages) <= seconds + 1 and percentages == sorted(set(percentages)), (seconds, done.stdout)


def test_file_uplink_says_what_happens_and_returns_once_ref_has_the_file(gds):
    """`fprime-gk file-uplink` and `fprime-gk files upload`: the lines, the wait and the exit codes of `fprime-cli file-uplink`."""
    out = gds.out
    write(f"{out}/local/waited.bin", content("waited.bin", 5000))
    receipt = r"Flight software confirmed receipt: .*FileHandling\.fileUplink\.FileReceived.*Received file %s\n"
    for command, name in ((["file-uplink", "local/waited.bin", "waited-1.bin"], "waited-1.bin"),
                          (["files", "upload", "local/waited.bin", "-d", "waited-2.bin"], "waited-2.bin")):
        done = gds.cli(*command)
        assert done.stderr == ""
        lines = re.sub(r"Uplinking 'waited\.bin': \d+%\n", "", done.stdout)
        expected = (re.escape(f"Queued 'local/waited.bin' for uplink to '{name}'\n"
                              f"All uplink packets sent for 'waited.bin' to '{name}'\n") + receipt % re.escape(name))
        assert re.fullmatch(expected, lines), done.stdout
        # It returned after the flight side had the file.
        assert read(f"{out}/{name}") == content("waited.bin", 5000)
    quick = gds.cli("file-uplink", "--no-wait", "local/waited.bin", "waited.bin")
    assert quick.stdout == "Queued 'local/waited.bin' for uplink to 'waited.bin'\n"
    finished(gds, "waited.bin")

    # No destination: refused, nothing is queued and nothing is sent.
    write(f"{out}/local/rooted.bin", content("rooted.bin", 50))
    sent = len(file_packets(gds))
    rooted = gds.cli("file-uplink", "local/rooted.bin", check=False)
    assert (rooted.returncode, rooted.stdout) == (2, "") and "<destination>" in rooted.stderr, rooted
    assert "<file-path> <destination>\n" in rooted.stderr, rooted.stderr
    assert not [f for f in gds.client.get("files/uplink")["files"] if f["name"] == "rooted.bin"] and len(file_packets(gds)) == sent
    # A destination Ref cannot open: failed, with the event of Ref as the reason, and the command line says so.
    refused = gds.cli("file-uplink", "local/rooted.bin", "/nonexistent-dir/sub/rooted.bin", check=False)
    entry = uplink(gds, "rooted.bin")
    assert entry["state"] == "failed" and "FileOpenError" in entry["reason"], entry
    assert refused.returncode == 1 and "Uplink of 'rooted.bin' failed: " in refused.stderr and "FileOpenError" in refused.stderr

    # "Send Cancel Packet" with no file being sent: packet index 0, the bytes of the Python GDS.
    for _ in range(2):
        before = len(file_packets(gds))
        assert gds.client.post("files/uplink/cancel-packet", {})["sequence"] == 0
        wait_for("the cancel packet", lambda: len(file_packets(gds)) == before + 1)
        assert file_packets(gds)[-1] == bytes.fromhex("00030300000000")

    # A file that is held longer than the time-out: exit code 1, and it is sent once the queue runs.
    gds.cli("files", "pause")
    late = gds.cli("file-uplink", "-t", "2", "local/waited.bin", "late.bin", check=False)
    assert (late.returncode, late.stdout, late.stderr) == (1, "Queued 'local/waited.bin' for uplink to 'late.bin'\n",
                                                           "Error: uplink of 'waited.bin' did not complete within 2.0 seconds; it is still queued: the uplink queue is paused, "
                                                           "`fprime-gk files resume` starts it\n")
    gds.cli("files", "resume")
    wait_for("the file that was held", lambda: os.path.exists(f"{out}/late.bin") and read(f"{out}/late.bin") == content("waited.bin", 5000), 60)
    missing = gds.cli("file-uplink", "local/none.bin", "none.bin", check=False)
    assert (missing.returncode, missing.stdout, missing.stderr) == (1, "", "Error: File not found at local/none.bin\n")
    # A value the GDS refuses: nothing is queued, and the refusal is on the error output.
    refused = gds.cli("file-uplink", "local/waited.bin", "refused.bin", "--file-uplink-cooldown=-1", check=False)
    assert (refused.returncode, refused.stdout) == (1, "") and refused.stderr.startswith("Error starting file uplink: "), refused


def test_each_upload_to_one_destination_prints_the_event_of_its_own_file(gds):
    """Uploads to one destination started together: each prints the `FileReceived` of its file, not the first."""
    for n in range(3):
        write(f"{gds.out}/local/own{n}.bin", content(f"own{n}", 2000))
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        jobs = [pool.submit(gds.cli, "files", "upload", f"local/own{n}.bin", "--destination", "own.bin")
                for n in range(3)]
        done = [job.result() for job in jobs]
    assert [d.returncode for d in done] == [0, 0, 0], [d.stderr for d in done]
    lines = [d.stdout.strip().splitlines()[-1] for d in done]
    assert all("confirmed receipt" in line and "Received file own.bin" in line for line in lines), lines
    # Three files were received at three times.
    assert len(set(lines)) == 3, lines


def test_a_name_is_sent_as_given_and_ref_writes_the_file_under_it(gds):
    """N9-1 on the flight side: a space, characters outside ASCII (with a notice), a path of more than 40 bytes,
    and one name twice."""
    out, after = gds.out, gds.client.cursor()
    gds.cli("files", "pause")
    # One name twice: two transfers to the same path; the second replaces the first on the spacecraft.
    for text in (b"first", b"second, the one that stays"):
        answer = gds.client.post("files/uplink", text, name="n9-twice.bin", directory="")
        assert answer["destination"] == "n9-twice.bin" and answer["notice"] is None, answer
    long_name = "n9-ab" + "\u00e9" * 30 + ".bin"
    given = {"n9 with space.txt": False, "n9-\u00fcni-\u00e9.txt": True, long_name: True}
    for name, notice in given.items():
        answer = gds.client.post("files/uplink", content(name, 600), name=name, directory="")
        assert answer["destination"] == name and bool(answer["notice"]) == notice, answer
    write(f"{out}/local/n9-cli-\u00e9.bin", b"cli")
    write(f"{out}/local/plain.bin", b"plain")
    done = upload(gds, "local/n9-cli-\u00e9.bin", "--destination", "n9-cli-\u00e9.bin")
    assert "Note: " in done.stdout and "outside ASCII" in done.stdout, done.stdout
    assert "Note" not in upload(gds, "local/plain.bin", "--destination", "n9 plain.bin").stdout
    gds.cli("files", "resume")

    wanted = ["n9-twice.bin", "n9-twice.bin", *given, "n9-cli-\u00e9.bin", "n9 plain.bin"]

    def all_finished():
        files = [f for f in gds.client.get("files/uplink")["files"] if f["destination"] in wanted]
        return len(files) == len(wanted) and all(f["state"] == "finished" for f in files)
    wait_for("the uploads", all_finished, 90)
    wait_for("the staged copies removed", lambda: os.listdir(f"{gds.store}/uplink") == [], 10)
    assert read(f"{out}/n9-twice.bin") == b"second, the one that stays"
    for name in given:
        assert read(f"{out}/{name}") == content(name, 600), name
    assert read(f"{out}/n9-cli-\u00e9.bin") == b"cli"

    # The events of Ref carry the name in a string of 40 bytes: the cut falls inside a two-byte character.
    events = [r for r in gds.records(EVENT, after_seq=after) if "fileUplink.FileReceived" in r["body"]["name"]]
    cut = [r for r in events if "n9-ab" in r["body"]["display_text"]]
    assert len(events) >= len(wanted) and len(cut) == 1, [r["body"]["display_text"] for r in events]
    with open(f"{out}/n9-cut-event.json", "w") as file:
        json.dump(cut[0], file, indent=1)
    shown = cut[0]["body"]["display_text"]
    assert shown.startswith("Received file n9-ab" + "\u00e9" * 17) and "\ufffd" in shown, shown


def test_file_content_is_in_files_only(gds):
    """After files went both ways: no record of any kind holds their bytes."""
    write(f"{gds.out}/local/kept.bin", content("kept.bin", 4000))
    upload(gds, "local/kept.bin", "--destination", "kept.bin")
    finished(gds, "kept.bin")
    gds.send("FileHandling.fileDownlink.SendFile", "down-source.bin", "kept-down.bin")
    wait_for("the downlink", lambda: downlinked(gds, "kept-down.bin"), 60)
    assert gds.records("fprime.file.packet") == [], "file packets are in the record store"
    kinds = [kind["id"] for kind in gds.client.get("kinds")]
    assert "fprime.file.uplink" in kinds and "raw.sent" in kinds, kinds
    needles = [content("kept.bin", 4000)[:64], content("down", DOWN_SIZE)[:64]]
    for kind in kinds:
        text = json.dumps(gds.records(kind))
        for needle in needles:
            assert needle.hex() not in text and base64.b64encode(needle[:48]).decode() not in text, f"file content found in records of kind {kind}"
    progress = gds.records(["fprime.file.uplink", "fprime.file.downlink"])
    assert {r["body"]["state"] for r in progress} >= {"queued", "transferring", "finished"}
    assert all(r["entity"] for r in progress)


@pytest.mark.parametrize("destinations", [("same.bin", "same.bin"), ("first.bin", "second.bin")], ids=["same", "other"])
def test_a_late_receipt_does_not_confirm_the_next_file(groundkit_bin, ref_bin, dictionary, out, monkeypatch, destinations):
    """The receipt of a file comes after the end packet of the next one, which lost a data packet on the way.

    The events of Ref name the destination only. To the same destination the late receipt is that of the
    first file and the second one is failed by the refusal that follows; to another one it is no one's.
    """
    held, lossy = wire.Faults(), wire.DropFilePacket(wire.spacecraft_id(dictionary))
    monkeypatch.setattr(lib.gds, "Proxy", lambda port: wire.Proxy(port, held, up=lossy))
    first, second = destinations
    with files_gds(groundkit_bin, ref_bin, dictionary, out) as gds:
        write(f"{gds.out}/local/a.bin", content("a", 2000))
        write(f"{gds.out}/local/b.bin", content("b", 20000))
        held.pause()
        try:
            upload(gds, "local/a.bin", "--destination", first)
            wait_for("a.bin to end without its receipt", lambda: uplink(gds, "a.bin")["state"] == "sent", 30)
            with concurrent.futures.ThreadPoolExecutor(1) as pool:
                waiting = pool.submit(gds.cli, "files", "upload", "local/b.bin", "--destination", second, check=False)
                sending = lambda: [f for f in gds.client.get("files/uplink")["files"] if f["name"] == "b.bin" and f["done"] >= 6000]
                wait_for("the first packets of b.bin", sending, 30)
                lossy.arm()
                wait_for("the end packet of b.bin", lambda: sum(p[2] == 2 for p in file_packets(gds)) == 2, 60)
                assert lossy.dropped, "no data packet of b.bin was lost"
                held.resume()
                answer = waiting.result()
        finally:
            held.resume()
        ended = wait_for("b.bin to end", lambda: uplink(gds, "b.bin")["state"] not in ("queued", "transferring") and uplink(gds, "b.bin"), 30)
        assert ended["state"] == "failed" and "PacketOutOfOrder" in ended["reason"], ended
        assert answer.returncode == 1 and "PacketOutOfOrder" in answer.stderr, (answer.stdout, answer.stderr)
        assert "confirmed receipt" not in answer.stdout, answer.stdout
        events = lambda: [r["body"]["name"].rsplit(".", 1)[1] for r in gds.records(EVENT) if ".fileUplink." in r["body"]["name"]]
        names = wait_for("the refusal of b.bin at its end packet", lambda: "BadChecksum" in events() and events(), 30)
        assert names.count("FileReceived") == 1 and names.index("FileReceived") < names.index("PacketOutOfOrder"), names
        assert uplink(gds, "b.bin")["state"] == "failed" and uplink(gds, "a.bin")["state"] == "sent"
        assert read(f"{gds.ref_dir}/{second}") != content("b", 20000)
        gds.healthy()


def test_a_link_lost_during_an_uplink_fails_it_and_pauses_the_queue(groundkit_bin, ref_bin, dictionary, out):
    """FIL-4: Ref goes away during an uplink. FIL-1: a queued file is removed with `fprime-gk files cancel`."""
    with files_gds(groundkit_bin, ref_bin, dictionary, out) as gds:
        write(f"{out}/local/big.bin", content("big", 3_000_000))
        write(f"{out}/local/one.bin", content("one", 1))
        upload(gds, "local/big.bin", "--destination", "big.bin")
        wait_for("the uplink of big.bin to start", lambda: uplink(gds, "big.bin")["done"] > 0, 30)
        upload(gds, "local/one.bin", "--destination", "later.bin")
        stop(gds.ref)
        failed = wait_for("the uplink to fail", lambda: uplink(gds, "big.bin")["state"] == "failed" and uplink(gds, "big.bin"), 30)
        assert failed["reason"]
        queue = gds.client.get("files/uplink")
        assert queue["paused"] and uplink(gds, "one.bin")["state"] == "queued", queue
        with pytest.raises(ApiError) as refused:
            gds.client.post("files/uplink/resume", {})
        assert refused.value.status == 503
        assert gds.cli("files", "resume", check=False).returncode != 0
        gds.cli("files", "cancel", uplink(gds, "one.bin")["id"])
        assert uplink(gds, "one.bin")["state"] == "removed"
        gds.healthy()


def test_an_uplink_the_flight_side_does_not_read_fails_and_the_next_file_is_kept(groundkit_bin, dictionary_kept, out):
    """FIL-5, with a flight side that connects and never reads: its buffers fill, there is no progress."""
    gds = Gds(groundkit_bin, out, "--framing", "fprime", "--files-directory", f"{out}/store", "--files-timeout", "1.5",
              "--files-cooldown", "0", dictionary=dictionary_kept)
    try:
        flight_side = wait_for("the link", lambda: socket.create_connection(("127.0.0.1", gds.link_port)))
        wait_for("the link state", lambda: gds.client.get("files/uplink")["link"] == "connected")
        for name, size in (("stuck.bin", 30_000_000), ("next.bin", 10)):
            write(f"{out}/local/{name}", content(name, size))
            upload(gds, f"local/{name}", "--destination", name)
        stuck = wait_for("the uplink without progress to fail",
                         lambda: uplink(gds, "stuck.bin")["state"] == "failed" and uplink(gds, "stuck.bin"), 60)
        assert "no progress" in stuck["reason"], stuck
        flight_side.close()
        gds.healthy()
    finally:
        gds.stop()


def test_an_upload_whose_content_ends_after_the_stop_signal_is_refused(groundkit_bin, dictionary_kept, out):
    """The GDS answers its open requests after the signal: an upload that ends then is refused with 503 `stopped`,
    not answered `queued` and dropped."""
    gds = Gds(groundkit_bin, out, "--files-directory", f"{out}/store", dictionary=dictionary_kept)
    try:
        address = ("127.0.0.1", gds.http)
        head = (f"POST /api/v1/files/uplink?name=late.bin&destination=late.bin HTTP/1.1\r\nHost: 127.0.0.1:{gds.http}\r\n"
                "Content-Length: 4000\r\nConnection: close\r\n\r\n")
        with socket.create_connection(address) as upload_, socket.create_connection(address) as idle:
            upload_.sendall(head.encode() + bytes(2000))
            wait_for("the copy to begin", lambda: os.listdir(f"{out}/store/uplink"))
            gds.process.terminate()
            # The GDS has seen the signal when it closes a connection that asks nothing.
            idle.settimeout(30)
            assert idle.recv(1) == b""
            upload_.sendall(bytes(2000))
            upload_.settimeout(30)
            answer = b""
            while part := upload_.recv(4096):
                answer += part
        assert answer.startswith(b"HTTP/1.1 503") and b'"stopped"' in answer, answer
        assert gds.process.wait(30) == 0
        assert os.listdir(f"{out}/store/uplink") == []
    finally:
        gds.stop()
