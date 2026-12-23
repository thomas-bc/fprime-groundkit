"""What a page of the record API costs the GDS in memory: no flight software, the test is the flight side.

The answer of `GET /records` is written from the records read; a JSON value of the whole page, with one of
every record, is not built on the way. The check is on memory, not on time: how far the peak resident memory
of the process rises for the largest page, against the size of that answer."""
import glob
import json
import socket
import struct
import sys
import urllib.request
import zlib

import pytest

from lib.gds import EVENT, Gds
from lib.process import wait_for

MANY = 10000  # the largest page of the record API


def event(identifier, seconds):
    """The packet of an event without arguments, in the F Prime framing."""
    payload = struct.pack(">HIHBII", 2, identifier, 0, 0, seconds, 0)
    head = b"\xde\xad\xbe\xef" + struct.pack(">I", len(payload))
    return head + payload + struct.pack(">I", zlib.crc32(head + payload))


def memory(gds, field):
    """`VmRSS` (resident now) or `VmHWM` (its peak since the start) of the GDS, in bytes."""
    with open(f"/proc/{gds.process.pid}/status") as file:
        return next(int(line.split()[1]) * 1024 for line in file if line.startswith(field + ":"))


@pytest.mark.skipif(not sys.platform.startswith("linux"), reason="the memory of the process is read from /proc")
def test_the_largest_page_costs_a_few_times_its_answer_not_a_json_value_of_every_record(groundkit_bin, dictionary_kept, out):
    with open(dictionary_kept) as file:
        no_op = next(e for e in json.load(file)["events"] if e["name"] == "CdhCore.cmdDisp.NoOpReceived")
    gds = Gds(groundkit_bin, f"{out}/live", "--framing", "fprime", dictionary=dictionary_kept)
    try:
        with socket.create_connection(("127.0.0.1", gds.link_port)) as link:
            link.sendall(b"".join(event(no_op["id"], n) for n in range(MANY)))
            wait_for("the events", lambda: gds.client.status()["counters"].get("kind.fprime.event", 0) == MANY, 120)
    finally:
        gds.stop()
    [database] = glob.glob(f"{out}/live/logs/*/gk-run.db")
    # A process that has done nothing else: its peak is the page asked for.
    gds = Gds(groundkit_bin, f"{out}/replay", "--replay", database)
    try:
        before = memory(gds, "VmRSS")
        with urllib.request.urlopen(f"{gds.url}/api/v1/records?kind={EVENT}&after_seq=0&limit={MANY}") as answer:
            body = answer.read()
        page = json.loads(body)
        assert len(page["records"]) == MANY and page["next"] is None, (len(page["records"]), page["next"])
        assert [int(r["seq"]) for r in page["records"]] == sorted({int(r["seq"]) for r in page["records"]})
        rise = memory(gds, "VmHWM") - before
        # With a JSON value of the page built first the rise was 20 times the answer and more; written from
        # the records it is 4 to 7 times (the records read, and the text).
        assert rise <= 10 * len(body), f"a page of {len(body)} bytes raised the memory of the GDS by {rise} bytes"
    finally:
        gds.stop()
