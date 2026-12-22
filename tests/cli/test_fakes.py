"""The two stand-ins for the GDS (`lib/fake_gds.py`, `python/tests/unit/fake_gds.py`) against `fprime-gk`: what a
stand-in answers has the keys and the types of the answer of the real one, so a change of the API that a
stand-in does not follow fails here and not nowhere.
"""
import importlib.util
import json
import socket
import struct
import zlib
from pathlib import Path

import pytest

from fprime_groundkit import ApiError, Client
from lib import fake_gds
from lib.gds import COMMAND, Gds
from lib.process import free_port, wait_for

ROOT = Path(__file__).resolve().parents[2]
FLOWN = ("fprime.event", "fprime.channel")
TIME = bytes([0, 2, 0, 0, 0, 0, 100, 0, 0, 0, 7])
# T.c.NoOp and T.c.Count = 256 of tests/data/dictionary.json, as flight software sends them.
PACKETS = (bytes([0, 2, 0, 0, 2, 0]) + TIME, bytes([0, 1, 0, 0, 3, 0]) + TIME + bytes([0, 0, 1, 0]))


def frame(packet):
    """F Prime framing: start word, size, packet, CRC-32 of all three."""
    head = struct.pack(">II", 0xDEADBEEF, len(packet)) + packet
    return head + struct.pack(">I", zlib.crc32(head))


def shape(value):
    """Keys and types of an answer; a list is the shape of its first element."""
    if isinstance(value, dict):
        return {key: shape(inner) for key, inner in value.items()}
    if isinstance(value, list):
        return [shape(value[0])] if value else []
    return "number" if isinstance(value, (int, float)) and not isinstance(value, bool) else type(value).__name__


def differences(fake, real, where=""):
    """Where the shape `fake` is not a part of the shape `real`. An empty list or a null says nothing of its type."""
    if isinstance(fake, dict) and isinstance(real, dict):
        missing = [f"{where}.{key}: not in the answer of fprime-gk" for key in fake if key not in real]
        return missing + [d for key in fake if key in real for d in differences(fake[key], real[key], f"{where}.{key}")]
    if isinstance(fake, list) and isinstance(real, list):
        return differences(fake[0], real[0], f"{where}[]") if fake and real else []
    return [] if fake == real or "NoneType" in (fake, real) else [f"{where}: {fake}, fprime-gk answers {real}"]


def answers(client, command, streaming=lambda: True):
    """What the clients read of a GDS that holds an event and a channel sample, by request: the shapes of the
    answers to the same requests."""
    seen = {"version": client.version()}
    for kind in FLOWN:  # what most checks on a stand-in read
        wait_for(f"a record of {kind}", lambda: client.get("records", kind=kind)["records"])
        seen[kind] = client.get("records", kind=kind)["records"][0]
    try:
        seen["cursor"] = client.get("cursor")
    except ApiError as absent:  # a stand-in has the routes its checks use
        assert absent.status == 404, absent
    seen["command"] = client.post("commands", {"name": command, "args": []})
    try:
        client.post("commands", {"name": "No.such.COMMAND", "args": []})
    except ApiError as refused:
        seen["refusal"] = {"status": refused.status}
    wait_for("the command record", lambda: client.get("records", kind=COMMAND)["records"])
    seen["records"] = client.get("records", kind=COMMAND)
    with client.stream(COMMAND) as stream:
        wait_for("the stream to be open", streaming)
        client.post("commands", {"name": command, "args": []})
        # The record of the refusal above may still be on its way to the stream: the one of this send is read.
        seen["stream"] = next(record for record in stream if record["body"].get("outcome") != "rejected")
    return {request: shape(answer) for request, answer in seen.items()}


@pytest.fixture(scope="module")
def real(groundkit_bin, module_out):
    gds = Gds(groundkit_bin, module_out, "--framing", "fprime", dictionary=ROOT / "tests/data/dictionary.json")
    # A command is sent on a link that is up: this end of it reads nothing.
    link = socket.create_connection(("127.0.0.1", gds.link_port))
    try:
        wait_for("the link", lambda: up(gds))
        link.sendall(b"".join(frame(packet) for packet in PACKETS))
        yield answers(gds.client, "T.c.NO_OP")
    finally:
        link.close()
        gds.stop()


def up(gds):
    try:
        return gds.send("T.c.NO_OP")
    except ApiError as refused:
        assert refused.code == "link_down", refused
        return None


def test_the_stand_in_of_the_terminal_checks_answers_as_groundkit_does(real):
    fake = fake_gds.Fake(free_port(), fake_gds.dictionary("A.b.GO"))
    try:
        client = Client(fake.url, name="check", check_version=False)
        fake.emit(fake_gds.event("A.b.Seen", "an event"))  # a cursor to read
        fake.emit(fake_gds.channel("A.b.Count", "256"))
        seen = answers(client, "A.b.GO", lambda: fake.streams)
    finally:
        fake.stop()
    seen.pop("refusal", None)  # refuses when a check asks it to (`refuse`), not by the dictionary
    assert not differences(seen, real), "\n".join(differences(seen, real))


def test_the_stand_in_of_the_python_client_answers_as_groundkit_does(real):
    spec = importlib.util.spec_from_file_location("python_fake_gds", ROOT / "python/tests/unit/fake_gds.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    fake = module.FakeGds()
    try:
        fake.event("a.b.Done")
        fake.channel("a.b.Count", 256)
        seen = answers(Client(fake.url, name="check", check_version=False), "a.b.RUN")
    finally:
        fake.close()
    assert not differences(seen, real), "\n".join(differences(seen, real))
