"""No byte of a connection is lost by `fprime-gk`, from its first one, and a killed GDS listens again at once.

Ref sometimes prints its two version events and does not write them to the socket (README.md): the
check compares with the bytes Ref wrote, not with what Ref printed.
"""
import glob
import time

import pytest

from lib import wire
from lib.gds import CHANNEL, EVENT, Gds, start_ref
from lib.process import stop, wait_for

VERSION_EVENTS = (0x1003000, 0x1003001)
IDLE_APID, EVENT_PACKET = 0x7FF, b"\x00\x02"


def event_ids(stream, frame_size):
    """The identifiers of the event packets in a stream of TM frames, in order."""
    found = []
    for frame in wire.frames(stream, "ccsds", frame_size):
        at, end = 6, frame_size - 2
        while at + 6 <= end:
            apid = int.from_bytes(frame[at:at + 2], "big") & 0x7FF
            size = int.from_bytes(frame[at + 4:at + 6], "big") + 1
            if apid == IDLE_APID:
                break
            data = frame[at + 6:at + 6 + size]
            if data[:2] == EVENT_PACKET:
                found.append(int.from_bytes(data[2:6], "big"))
            at += 6 + size
    return found


@pytest.mark.parametrize("start", range(8))
def test_raw_log_and_events_are_the_bytes_ref_wrote(groundkit_bin, ref_bin, dictionary, out, start):
    frame_size = wire.tm_frame_size(dictionary)
    gds = Gds(groundkit_bin, out, "--database", f"{out}/gds.db", dictionary=dictionary)
    try:
        ref, proxy = start_ref(ref_bin, gds, proxied=True)
        wait_for("three frames from Ref", lambda: len(proxy.downlink) >= 3 * frame_size)
        stop(ref)
        assert proxy.ended.wait(10), "the proxy did not see Ref close the connection"
        wire_bytes = bytes(proxy.downlink)

        def raw():
            return b"".join(bytes.fromhex(line.split()[2]) for path in glob.glob(f"{out}/logs/*/raw.log")
                            for line in open(path) if line.split()[1] == "recv")
        wait_for("the raw log", lambda: len(raw()) >= len(wire_bytes), 10)
        assert raw() == wire_bytes, f"the raw log has {len(raw())} bytes, Ref wrote {len(wire_bytes)}"
        sent = event_ids(wire_bytes, frame_size)
        wait_for("the event records", lambda: len(gds.records(EVENT, after_seq=0)) >= len(sent), 10)
        assert [r["id"] for r in gds.records(EVENT, after_seq=0)] == sent
        with open(f"{out}/ref.log", errors="replace") as file:
            printed = file.read()
        assert all(f"({number})" in printed for number in VERSION_EVENTS), "Ref did not print its version events"
    finally:
        gds.stop()


def test_killed_gds_listens_on_the_same_port_again_at_once(groundkit_bin, ref_bin, dictionary, out):
    # On every interface, as a GDS that takes flight software from another machine.
    gds = Gds(groundkit_bin, out, "--database", f"{out}/gds.db", dictionary=dictionary, link_host="0.0.0.0")
    ref = start_ref(ref_bin, gds)
    try:
        gds.wait_for_telemetry()
        gds.kill()
        began = time.monotonic()
        gds.start()
        before = len(wait_for("fprime-gk again", lambda: gds.records(CHANNEL, after_seq=0), 5))

        def again():
            gds.answers()
            return len(gds.records(CHANNEL, after_seq=0)) > before
        wait_for("telemetry after the restart", again, 5)
        assert time.monotonic() - began < 5 and "Address already in use" not in gds.log_text()
    finally:
        stop(ref)
        gds.stop()
