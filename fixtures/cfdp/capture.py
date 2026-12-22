#!/usr/bin/env python3
"""Makes the files of this directory from a running CFDP `Ref`: see README.md.

Usage: capture.py <fprime-gk> <artefacts of the cfdp Ref> <work directory>

Run with a Python that has `spacepackets` (the PDUs of the uplink are built with it); nothing of the
product is imported. The downlink is read from raw.log, the frames as they came from the link.
"""
import base64
import hashlib
import json
import os
import random
import socket
import struct
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

from spacepackets.cfdp import ChecksumType, TransmissionMode
from spacepackets.cfdp.conf import PduConfig
from spacepackets.cfdp.pdu import EofPdu, FileDataPdu, MetadataParams, MetadataPdu
from spacepackets.cfdp.pdu.file_data import FileDataParams
from spacepackets.util import ByteFieldU8

HERE = Path(__file__).resolve().parent
MANAGER = "FileHandlingCfdp.cfdpManager"
FLIGHT, GROUND = 42, 100  # LocalEid of CfdpManager; the entity it sends to here, and the source of the uplink
SEGMENT = 981  # OutgoingFileChunkSize of CfdpManager
FILE_APID = 3  # ComCfg.Apid.FW_PACKET_FILE
SIZES = {"empty": 0, "few": 11, "segment": SEGMENT, "segment-plus-1": SEGMENT + 1, "large": 300_000}


def free_port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def content(name):
    return b"hello CFDP\n" if name == "few" else random.Random(name).randbytes(SIZES[name])


def modular_checksum(data):
    """CCSDS 727.0-B-5 annex F: the sum of the file as big-endian 32-bit words, the last one padded with zeros."""
    data += bytes(-len(data) % 4)
    return sum(struct.unpack(f">{len(data) // 4}I", data)) & 0xFFFFFFFF


def uplink_pdus(sequence, data, destination):
    """Metadata, File Data, EOF of one class 1 transaction from the ground, as `spacepackets` writes them."""
    conf = PduConfig(ByteFieldU8(GROUND), ByteFieldU8(FLIGHT), ByteFieldU8(sequence), TransmissionMode.UNACKNOWLEDGED)
    metadata = MetadataParams(False, ChecksumType.MODULAR, len(data), "ground.bin", destination)
    pdus = [MetadataPdu(conf, metadata)]
    pdus += [FileDataPdu(conf, FileDataParams(data[at:at + SEGMENT], at)) for at in range(0, len(data), SEGMENT)]
    pdus.append(EofPdu(conf, modular_checksum(data), len(data)))
    return [bytes(pdu.pack()) for pdu in pdus]


def file_packets(raw_log, frame_size=1024):
    """The data field of every space packet of the file APID in the TM frames of raw.log, in order."""
    found = []
    for line in Path(raw_log).read_text().splitlines():
        _, direction, data = line.split()
        if direction != "recv":
            continue
        data = bytes.fromhex(data)
        for start in range(0, len(data), frame_size):
            frame = data[start + 6:start + frame_size - 2]  # between the primary header and the error control field
            at = 0
            while at + 6 <= len(frame):
                apid = struct.unpack_from(">H", frame, at)[0] & 0x7FF
                end = at + 6 + struct.unpack_from(">H", frame, at + 4)[0] + 1
                if apid == FILE_APID:
                    found.append(frame[at + 6:end])
                at = end
    return found


def sequence_number(packet):
    """The transaction sequence number of a PDU that follows the two bytes of the packet descriptor."""
    entity, number = (packet[5] >> 4 & 7) + 1, (packet[5] & 7) + 1
    return int.from_bytes(packet[6 + entity:6 + entity + number], "big")


def write_pdus(path, packets):
    """Each packet (`00 03`, then the PDU) after its length as a big-endian U16."""
    path.parent.mkdir(exist_ok=True)
    path.write_bytes(b"".join(struct.pack(">H", len(packet)) + packet for packet in packets))


class Gds:
    def __init__(self, fprime_gk, deployment, work):
        self.url = f"http://127.0.0.1:{free_port()}/api/v1"
        command = [fprime_gk, "run", "--deployment", deployment, "--bind", self.url[7:-7], "--logs", "logs",
                   "--comm-tcp-address", f"127.0.0.1:{free_port()}"]
        self.process = subprocess.Popen(command, cwd=work, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.wait(lambda: self.call("/records?kind=fprime.channel&limit=1")["records"], "telemetry")
        self.raw_log = next(Path(work, "logs").glob("*/raw.log"))

    def call(self, path, body=None):
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(self.url + path, data, {"Content-Type": "application/json"})
        with urllib.request.urlopen(request) as answer:
            return json.load(answer)

    @staticmethod
    def wait(condition, what, timeout=120):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            try:
                if found := condition():
                    return found
            except OSError:
                pass
            time.sleep(0.2)
        sys.exit(f"capture.py: no {what} in {timeout} s")

    def event(self, after, *names):
        """The first event after record `after` whose name is one of `names`."""
        def found():
            events = self.call(f"/records?kind=fprime.event&after_seq={after}&limit=10000")["records"]
            return [e["body"] for e in events if e["body"]["name"].split(".")[-1] in names]
        return self.wait(found, " or ".join(names))[0]


def main(fprime_gk, deployment, work):
    work = Path(work).resolve()
    work.mkdir(parents=True, exist_ok=True)
    for name in SIZES:
        (work / f"{name}.bin").write_bytes(content(name))
    gds = Gds(os.path.abspath(fprime_gk), os.path.abspath(deployment), work)
    try:
        # Downlink: SendFile(channel 0, to entity 100, class 1, keep the file, priority 0, source, destination).
        sequences = {}
        for name in SIZES:
            after = gds.call("/cursor")["seq"]
            arguments = [0, GROUND, "CLASS_1", "KEEP", 0, f"{name}.bin", f"downlink/{name}.bin"]
            gds.call("/commands", {"name": f"{MANAGER}.SendFile", "args": arguments})
            sequences[name] = gds.event(after, "TxFileQueued")["args"]["transactionSeq"]
            ended = gds.event(after, "TxFileTransferCompleted", "TxFileTransferFailed")
            print(f"downlink {name}: {ended['display_text']}")
        # Uplink: one packet per PDU through POST /raw, which frames it like any other packet.
        for sequence, name in enumerate(SIZES, start=1):
            after = gds.call("/cursor")["seq"]
            packets = [b"\x00\x03" + pdu for pdu in uplink_pdus(sequence, content(name), f"uplink-{name}.bin")]
            for packet in packets:
                gds.call("/raw", {"data": base64.b64encode(packet).decode()})
            ended = gds.event(after, "RxFileTransferCompleted", "RxFileTransferFailed")
            print(f"uplink {name}: {ended['display_text']}")
            received = (work / f"uplink-{name}.bin").read_bytes()
            assert received == content(name), f"uplink-{name}.bin is not what was sent"
            if name != "large":  # 300 kB that the downlink already holds in the same segments
                write_pdus(HERE / "uplink" / f"{name}.pdus", packets)
        time.sleep(2)  # the frame that holds the last EOF is in raw.log
        downlink = file_packets(gds.raw_log)
    finally:
        gds.process.terminate()
        gds.process.wait()
    for name, sequence in sequences.items():
        packets = [packet for packet in downlink if sequence_number(packet) == sequence]
        print(f"downlink {name}: {len(packets)} PDUs")
        if packets:
            write_pdus(HERE / "downlink" / f"{name}.pdus", packets)
    with open(HERE / "files.sha256", "w") as sums:
        for name in SIZES:
            sums.write(f"{hashlib.sha256(content(name)).hexdigest()}  {name}.bin\n")
            if SIZES[name] <= 2 * SEGMENT:
                (HERE / f"{name}.bin").write_bytes(content(name))


if __name__ == "__main__":
    main(*sys.argv[1:])
