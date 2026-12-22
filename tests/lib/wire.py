"""The bytes of a link: a proxy that keeps them, and the frames and packets in them."""
import binascii
import json
import random
import socket
import struct
import threading
import time
import zlib

START_WORD = bytes.fromhex("deadbeef")
FILE_PACKET = 3
IDLE_APID, EVENT_PACKET = 0x7FF, b"\x00\x02"


class Proxy:
    """Sits between Ref (a TCP client) and a GDS (a TCP server) and keeps the bytes of both directions.

    `link(data)` stands for a link that is not a clean one: it is given each piece Ref wrote and returns the
    pieces the GDS gets, each sent on its own. `downlink` is what Ref wrote, `delivered` what the GDS got.
    """

    def __init__(self, gds_port, link=None):
        self.downlink, self.uplink, self.delivered = bytearray(), bytearray(), bytearray()
        self.gds_port, self.link = gds_port, link
        self.server = socket.create_server(("127.0.0.1", 0))
        self.port = self.server.getsockname()[1]
        # Set once Ref has closed its side and every byte it wrote was passed on.
        self.ended = threading.Event()
        threading.Thread(target=self._run, daemon=True).start()

    def _run(self):
        ref, _ = self.server.accept()
        gds = socket.create_connection(("127.0.0.1", self.gds_port))
        # Each piece leaves as it is given: the GDS reads the pieces, not what the system would gather.
        gds.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        threading.Thread(target=self._pump, args=(gds, ref, self.uplink), daemon=True).start()
        self._pump(ref, gds, self.downlink, self.link)
        gds.close()
        self.ended.set()

    def _pump(self, source, sink, log, link=None):
        try:
            while data := source.recv(4096):
                log.extend(data)
                for piece in link(data) if link else [data]:
                    sink.sendall(piece)
                    if link:
                        self.delivered.extend(piece)
        except OSError:
            pass


def whole_frames(stream, framing, frame_size=1024):
    """The stream up to the end of its last whole frame: a capture stops anywhere."""
    if framing == "ccsds":
        return bytes(stream[:len(stream) // frame_size * frame_size])
    end = at = 0
    while (at := stream.find(START_WORD, at)) >= 0 and at + 12 <= len(stream):
        at += 8 + struct.unpack_from(">I", stream, at + 4)[0] + 4
        if at <= len(stream):
            end = at
    return bytes(stream[:end])


def frames(stream, framing, frame_size=1024):
    """The whole frames of a downlink stream, one by one."""
    stream = whole_frames(stream, framing, frame_size)
    if framing == "ccsds":
        return [stream[at:at + frame_size] for at in range(0, len(stream), frame_size)]
    found, at = [], 0
    while (at := stream.find(START_WORD, at)) >= 0:
        end = at + 8 + struct.unpack_from(">I", stream, at + 4)[0] + 4
        found.append(stream[at:end])
        at = end
    return found


def tc_frames(stream, scid):
    """The TC frames of an uplink stream, whole: header (5 bytes), data, CRC-16.

    Bytes between frames are skipped, as in `packets`.
    """
    found, at, start = [], 0, struct.pack(">H", 0x2000 | scid & 0x3FF)
    while (at := stream.find(start, at)) >= 0 and at + 7 <= len(stream):
        end = at + (struct.unpack_from(">H", stream, at + 2)[0] & 0x3FF) + 1
        if end <= len(stream) and binascii.crc_hqx(bytes(stream[at:end - 2]), 0xFFFF) == struct.unpack_from(">H", stream, end - 2)[0]:
            found.append(bytes(stream[at:end]))
            at = end
        else:
            at += 1
    return found


def space_packets(stream, scid):
    """The F Prime packets of an uplink stream of TC frames: the data of each space packet."""
    found = []
    for frame in tc_frames(stream, scid):
        data, at = frame[5:-2], 0
        while at + 6 <= len(data):
            end = at + 6 + struct.unpack_from(">H", data, at + 4)[0] + 1
            found.append(data[at + 6:end])
            at = end
    return found


def packets(stream):
    """The packets of a stream of F Prime frames: start word, length, packet, CRC-32.

    Bytes between frames are skipped: the Python GDS sends a keep-alive text there.
    """
    found, at = [], 0
    while (at := stream.find(START_WORD, at)) >= 0 and at + 12 <= len(stream):
        length = struct.unpack_from(">I", stream, at + 4)[0]
        end = at + 8 + length
        assert zlib.crc32(stream[at:end]) == struct.unpack_from(">I", stream, end)[0], f"bad CRC at byte {at}"
        found.append(bytes(stream[at + 8:end]))
        at = end + 4
    return found


def downlink_packets(stream, framing, frame_size=1024):
    """The F Prime packets of a downlink stream that nothing damaged, in order, whatever the framing."""
    if framing != "ccsds":
        return packets(whole_frames(stream, framing))
    found = []
    for frame in frames(stream, "ccsds", frame_size):
        # Primary header (6 bytes), space packets up to the idle packet, CRC-16.
        at, end = 6, frame_size - 2
        while at + 6 <= end:
            apid = int.from_bytes(frame[at:at + 2], "big") & 0x7FF
            size = int.from_bytes(frame[at + 4:at + 6], "big") + 1
            if apid == IDLE_APID:
                break
            found.append(bytes(frame[at + 6:at + 6 + size]))
            at += 6 + size
    return found


def event_ids(stream, framing, frame_size=1024):
    """The identifiers of the event packets of a downlink stream, in order."""
    return [int.from_bytes(p[2:6], "big") for p in downlink_packets(stream, framing, frame_size) if p[:2] == EVENT_PACKET]


def uplink_packets(stream, framing, scid):
    """The F Prime packets the GDS put on the link, whatever the framing."""
    return space_packets(stream, scid) if framing == "ccsds" else packets(stream)


def constant(dictionary, name, default):
    with open(dictionary) as file:
        constants = {c["qualifiedName"]: c["value"] for c in json.load(file).get("constants", [])}
    return constants.get(name, default)


def spacecraft_id(dictionary):
    """`ComCfg.SpacecraftId` of a dictionary file, which the TC frames carry."""
    return constant(dictionary, "ComCfg.SpacecraftId", 0x44)


def tm_frame_size(dictionary):
    """`ComCfg.TmFrameFixedSize` of a dictionary file: the size of every TM frame."""
    return constant(dictionary, "ComCfg.TmFrameFixedSize", 1024)


class Degraded(Proxy):
    """A `Proxy` whose link is bad, in both directions: `faults` maps a fault to its size.

    `delay`: seconds each chunk read is held before it is passed on. `drop`: the fraction of chunks that are
    lost. `corrupt`: the fraction of chunks that have one bit flipped. `pause()` holds every byte until
    `resume()`, which passes them on. The same `seed` gives the same faults on the same chunks. The bytes
    kept are those read, before the fault.
    """

    def __init__(self, gds_port, seed=0, **faults):
        unknown = set(faults) - {"delay", "drop", "corrupt"}
        if unknown:
            raise ValueError(f"no fault named {', '.join(sorted(unknown))}: delay, drop, corrupt")
        self.faults, self.random = faults, random.Random(seed)
        self.open = threading.Event()
        self.open.set()
        super().__init__(gds_port)

    def pause(self):
        self.open.clear()

    def resume(self):
        self.open.set()

    def _run(self):
        ref, _ = self.server.accept()
        gds = socket.create_connection(("127.0.0.1", self.gds_port))
        threading.Thread(target=self._degrade, args=(gds, ref, self.uplink), daemon=True).start()
        self._degrade(ref, gds, self.downlink)
        gds.close()
        self.ended.set()

    def _degrade(self, source, sink, log):
        try:
            while data := source.recv(4096):
                log.extend(data)
                if delay := self.faults.get("delay"):
                    time.sleep(delay)  # the delay of the link this proxy stands for
                self.open.wait()
                if self.random.random() < self.faults.get("drop", 0):
                    continue
                if self.random.random() < self.faults.get("corrupt", 0):
                    at = self.random.randrange(len(data))
                    data = data[:at] + bytes([data[at] ^ 1 << self.random.randrange(8)]) + data[at + 1:]
                sink.sendall(data)
        except OSError:
            pass
