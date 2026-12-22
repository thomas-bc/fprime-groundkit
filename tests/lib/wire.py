"""The bytes of a link: a proxy that keeps them, and the frames and packets in them."""
import binascii
import json
import socket
import struct
import threading
import zlib

START_WORD = bytes.fromhex("deadbeef")
FILE_PACKET = 3


class Proxy:
    """Sits between Ref (a TCP client) and a GDS (a TCP server) and keeps the bytes of both directions."""

    def __init__(self, gds_port):
        self.downlink, self.uplink = bytearray(), bytearray()
        self.gds_port = gds_port
        self.server = socket.create_server(("127.0.0.1", 0))
        self.port = self.server.getsockname()[1]
        # Set once Ref has closed its side and every byte it wrote was passed on.
        self.ended = threading.Event()
        threading.Thread(target=self._run, daemon=True).start()

    def _run(self):
        ref, _ = self.server.accept()
        gds = socket.create_connection(("127.0.0.1", self.gds_port))
        threading.Thread(target=self._pump, args=(gds, ref, self.uplink), daemon=True).start()
        self._pump(ref, gds, self.downlink)
        gds.close()
        self.ended.set()

    @staticmethod
    def _pump(source, sink, log):
        try:
            while data := source.recv(4096):
                log.extend(data)
                sink.sendall(data)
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
