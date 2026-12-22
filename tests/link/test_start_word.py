"""`--framing-fprime-start-word`: the F Prime framing under the start word of a project, sent and taken (LNK-4).

No Ref: the check is the flight side of the link.
"""
import json
import socket
import struct
import zlib

import pytest

from lib.gds import COMMAND, EVENT, Gds
from lib.process import wait_for

NO_OP = "CdhCore.cmdDisp.CMD_NO_OP"
DECAF = bytes.fromhex("decafbad")


def frame(start, payload):
    head = start + struct.pack(">I", len(payload))
    return head + payload + struct.pack(">I", zlib.crc32(head + payload))


@pytest.mark.parametrize("given", ["option", "file"])
def test_the_start_word_is_the_one_sent_and_the_one_taken(groundkit_bin, dictionary_kept, out, given):
    with open(dictionary_kept) as file:
        dictionary = json.load(file)
    received = next(e["id"] for e in dictionary["events"] if e["name"] == "CdhCore.cmdDisp.NoOpReceived")
    opcode = next(c["opcode"] for c in dictionary["commands"] if c["name"] == NO_OP)
    options = ["--framing", "fprime"]
    if given == "option":
        options += ["--framing-fprime-start-word", "0xDECAFBAD"]
    else:
        with open(f"{out}/fprime-gk.toml", "w") as file:
            file.write('[plugins.framing-fprime]\nstart-word = "0xDECAFBAD"\n')
    gds = Gds(groundkit_bin, out, *options, dictionary=dictionary_kept)
    try:
        flight = socket.create_connection(("127.0.0.1", gds.link_port), timeout=10)
        wait_for("the link connected", lambda: gds.client.status()["link"]["state"] == "connected", 10)

        gds.send(NO_OP)
        wait_for("the command record", lambda: len(gds.records(COMMAND)) == 1)
        expected = frame(DECAF, struct.pack(">HI", 0, opcode))
        sent = b""
        while len(sent) < len(expected):
            sent += flight.recv(len(expected) - len(sent))
        assert sent == expected

        # A frame under the word of F Prime is not one of this link; the frame after it, under the word given, is.
        stock = frame(bytes.fromhex("deadbeef"), struct.pack(">HIHBII", 2, received, 0, 0, 1, 0))
        flight.sendall(stock + frame(DECAF, struct.pack(">HIHBII", 2, received, 0, 0, 2, 0)))
        wait_for("the event", lambda: len(gds.records(EVENT)) == 1)
        assert gds.records(EVENT)[0]["body"]["name"] == "CdhCore.cmdDisp.NoOpReceived"
        discarded = [r for r in gds.records() if r["kind"] not in (EVENT, COMMAND) and r["body"].get("reason") == "no start word"]
        assert len(discarded) == 1, gds.records()
        flight.close()
    finally:
        gds.stop()
