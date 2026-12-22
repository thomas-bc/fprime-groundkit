"""`fprime-gk` and `Ref` on a link that is not a clean one, once per framing.

A link that delivers a few bytes at a time (a serial line, a slow network) loses nothing: the records are
those of the bytes Ref wrote. A link that loses, changes and adds bytes costs the frames it touched and no
more: the loss is recorded, no damaged packet is decoded, and the frames that follow are read again.
"""
import itertools

import pytest

from lib import wire
from lib.gds import EVENT, Gds
from lib.process import start, stop, wait_for

NO_OP = "CdhCore.cmdDisp.CMD_NO_OP"
PROBLEMS = ["gds.decode_error", "gds.unknown_packet"]
# The sizes of the pieces of the first link, over and over: a frame is cut anywhere, its header included.
SIZES = (1, 2, 5, 13, 89, 610, 3)


def in_pieces():
    sizes = itertools.cycle(SIZES)

    def link(data):
        pieces = []
        while data:
            size = next(sizes)
            pieces.append(data[:size])
            data = data[size:]
        return pieces
    return link


class Damage:
    """A link that is clean until `begin`, then harms the bytes at three places, each further than the largest
    frame from the one before: five bytes lost, one byte changed, nine bytes added."""
    # How far apart, by framing. A TM frame has 1024 bytes and Ref fills the link with them; with F Prime
    # framing a frame is a packet (512 bytes at most) and Ref writes a few hundred bytes a second.
    APART = {"ccsds": 3_000, "fprime": 700}

    def __init__(self, framing):
        apart = self.APART[framing]
        self.places = ((apart, "lose"), (3 * apart, "change"), (5 * apart, "add"))
        self.end = 7 * apart
        self.since = None
        self.seen = 0

    def begin(self):
        self.since = self.seen

    def done(self):
        return self.since is not None and self.seen >= self.since + self.end

    def __call__(self, data):
        start, self.seen = self.seen, self.seen + len(data)
        if self.since is None:
            return [data]
        data = bytearray(data)
        # From the last place to the first: the places before are not moved by what is done here.
        for place, harm in reversed(self.places):
            at = self.since + place - start
            if 0 <= at < len(data):
                if harm == "lose":
                    del data[at:at + 5]
                elif harm == "change":
                    data[at] ^= 0x40
                else:
                    data[at:at] = bytes(range(0xA0, 0xA9))
        return [bytes(data)]


@pytest.fixture(params=["ccsds", "fprime"])
def link(request, groundkit_bin, ref_bin, dictionary, ref_fprime_bin, dictionary_fprime, out):
    """Starts a GDS and a Ref with `through` between them: (gds, ref, proxy, framing, size of a TM frame)."""
    framing = request.param
    ref_bin, dictionary = (ref_bin, dictionary) if framing == "ccsds" else (ref_fprime_bin, dictionary_fprime)
    started = []

    def begin(through=None):
        through = through or Damage(framing)
        gds = Gds(groundkit_bin, out, "--framing", framing, dictionary=dictionary)
        started.append(gds)
        proxy = wire.Proxy(gds.link_port, through)
        ref = start([ref_bin, "-a", "127.0.0.1", "-p", str(proxy.port)], f"{out}/ref.log", cwd=out)
        started.append(ref)
        gds.wait_for_telemetry()
        return gds, ref, proxy, framing, wire.tm_frame_size(dictionary)

    yield begin
    for process in reversed(started):
        process.stop() if isinstance(process, Gds) else stop(process)


def no_op(gds):
    """A command, and the event that says Ref ran it: both directions of the link work."""
    after = gds.client.cursor()
    gds.send(NO_OP)
    gds.wait_for_event("OpCodeCompleted", after)


def wrote(ref, proxy, framing, frame_size):
    """Stop Ref; the identifiers of the events in the bytes it wrote."""
    stop(ref)
    assert proxy.ended.wait(10), "the proxy did not see Ref close the connection"
    return wire.event_ids(bytes(proxy.downlink), framing, frame_size)


def test_a_link_that_delivers_a_few_bytes_at_a_time_loses_nothing(link):
    gds, ref, proxy, framing, frame_size = link(in_pieces())
    no_op(gds)
    assert not gds.records(["raw.discarded", *PROBLEMS]), "bytes were discarded or not decoded on a link that lost none"
    sent = wrote(ref, proxy, framing, frame_size)
    assert proxy.delivered == proxy.downlink
    wait_for("the event records", lambda: len(gds.records(EVENT, after_seq=0)) >= len(sent), 10)
    assert [r["id"] for r in gds.records(EVENT, after_seq=0)] == sent
    assert not gds.records(PROBLEMS)
    gds.healthy()


def test_a_link_that_damages_bytes_costs_the_frames_it_touched_and_is_read_again(link):
    gds, ref, proxy, framing, frame_size = link()
    damage = proxy.link
    no_op(gds)
    before = len(gds.records(EVENT, after_seq=0))
    damage.begin()
    wait_for("the damaged bytes to pass", damage.done, 60)

    no_op(gds)
    assert gds.client.status()["link"]["state"] == "connected"
    assert gds.records("raw.discarded"), "bytes were lost, changed and added, and nothing is recorded as discarded"
    sent = wrote(ref, proxy, framing, frame_size)
    assert proxy.delivered != proxy.downlink
    got = [r["id"] for r in gds.records(EVENT, after_seq=0)]
    assert got[:before] == sent[:before], "an event from before the damage is missing"
    # What is decoded is what Ref sent, in its order, less what the damaged frames held.
    rest = iter(sent)
    assert all(event in rest for event in got), "an event is decoded that Ref did not send, or out of order"
    assert not gds.records(PROBLEMS), "a damaged packet reached a decoder"
    gds.healthy()


class Frames:
    """A link that passes whole TM frames and, after `begin`, loses or swaps the frames at chosen places."""

    def __init__(self, size, harm, at):
        self.size, self.harm, self.at = size, harm, at
        self.held, self.count, self.since, self.swapped, self.harmed = b"", 0, None, None, []

    def begin(self):
        self.since = self.count

    def done(self):
        return self.since is not None and self.count > self.since + max(self.at) + 3

    def __call__(self, data):
        self.held += data
        out = []
        while len(self.held) >= self.size:
            frame, self.held = self.held[:self.size], self.held[self.size:]
            place = None if self.since is None else self.count - self.since
            self.count += 1
            if self.swapped is not None:
                out += [frame, self.swapped]
                self.swapped = None
            elif place in self.at:
                self.harmed.append(frame)
                if self.harm == "swap":
                    self.swapped = frame
            else:
                out.append(frame)
        return out


@pytest.mark.parametrize("harm, at, reasons", [
    ("lose", (5, 9, 13), ["(1 missing)"] * 3),
    ("lose", (5, 6, 7), ["(3 missing)"]),
    ("swap", (5,), ["(1 missing)", "(repeated or out of order)", "(1 missing)"]),
])
def test_whole_tm_frames_lost_or_out_of_order_are_recorded(harm, at, reasons, groundkit_bin, ref_bin, dictionary, out):
    gds = Gds(groundkit_bin, out, dictionary=dictionary)
    frames = Frames(wire.tm_frame_size(dictionary), harm, at)
    proxy = wire.Proxy(gds.link_port, frames)
    ref = start([ref_bin, "-a", "127.0.0.1", "-p", str(proxy.port)], f"{out}/ref.log", cwd=out)
    try:
        gds.wait_for_telemetry()
        assert not gds.records("gds.sequence_gap"), "a gap is recorded on a link that lost nothing"
        frames.begin()
        wait_for("the harmed frames to pass", frames.done, 60)
        no_op(gds)
        gaps = [r["body"]["reason"] for r in gds.records("gds.sequence_gap")]
        of_frames = [reason for reason in gaps if reason.startswith("TM frames of virtual channel 1: count ")]
        assert [reason[reason.index("("):] for reason in of_frames] == reasons, gaps
        # The packets of the frames that went have sequence counts, which the next ones do not follow.
        lost = harm == "lose" and any(wire.downlink_packets(frame, "ccsds", frames.size) for frame in frames.harmed)
        assert not lost or any(reason.startswith("Space Packets of APID ") for reason in gaps), gaps
        assert gds.client.status()["counters"]["sequence_gaps"] == len(gaps)
        assert not gds.records(PROBLEMS), "a packet of a frame that arrived was not decoded"
        gds.healthy()
    finally:
        gds.stop()
        stop(ref)
