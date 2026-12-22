"""`fprime-gk run` against a running Ref, once per framing: commands through the API, the events and
channel samples they cause read back through the record API and the WebSocket stream."""
import json

import pytest

from lib.gds import CHANNEL, COMMAND, EVENT, flight
from lib.process import wait_for

NO_OP = "CdhCore.cmdDisp.CMD_NO_OP"
NO_OP_STRING = "CdhCore.cmdDisp.CMD_NO_OP_STRING"
DISPATCHED = "CdhCore.cmdDisp.CommandsDispatched"


@pytest.fixture(scope="module", params=["ccsds", "fprime"])
def gds(request, groundkit_bin, ref_bin, dictionary, ref_fprime_bin, dictionary_fprime, module_out):
    ref, described = (ref_bin, dictionary) if request.param == "ccsds" else (ref_fprime_bin, dictionary_fprime)
    with flight(groundkit_bin, ref, described, f"{module_out}/{request.param}", "--framing", request.param) as gds:
        gds.framing, gds.dictionary = request.param, described
        yield gds
        problems = gds.records(["gds.decode_error", "gds.unknown_packet", "raw.discarded"])
        assert not problems, problems[:3]
        gds.healthy()


def completed(gds, after):
    return [r for r in gds.records(EVENT, after_seq=after) if r["body"]["name"].endswith("OpCodeCompleted")]


def test_link_is_connected(gds):
    assert gds.client.status()["link"]["state"] == "connected"


def test_commands_give_events_and_channel_samples(gds):
    start = gds.client.cursor()
    sent = [gds.send(NO_OP), gds.send(NO_OP_STRING, "hello")]
    wait_for("the records of the commands", lambda: len(gds.records(COMMAND, after_seq=start)) == 2)
    assert [r["seq"] for r in gds.records(COMMAND, after_seq=start)] == [s["seq"] for s in sent]
    wait_for("the commands to complete", lambda: len(completed(gds, start)) == 2)

    events = gds.records(EVENT, after_seq=start)
    texts = {e["body"]["name"].split(".")[-1]: e["body"]["display_text"] for e in events}
    assert texts["NoOpReceived"] == "Received a NO-OP command"
    assert texts["NoOpStringReceived"] == "Received a NO-OP string=hello"
    assert all(e["flight_time"]["seconds"] > 0 and e["ground_time"].endswith("Z") for e in events)

    counted = wait_for("the command counter", lambda: [
        r for r in gds.records(CHANNEL, after_seq=start, filters=[f"name:eq:{DISPATCHED}"]) if int(r["body"]["value"]) >= 2])
    assert counted
    assert any(r["body"]["name"] == DISPATCHED for r in gds.client.latest(CHANNEL))


def test_stream_replays_history_then_follows_live(gds):
    start = gds.client.cursor()
    gds.send(NO_OP)
    wait_for("the command to complete", lambda: completed(gds, start))
    events = gds.records(EVENT, after_seq=start)

    # Everything since `start` is stored when the stream opens; the next command is sent after the replay is read.
    with gds.client.stream(after_seq=start) as stream:
        records = iter(stream)
        cursor = gds.client.cursor()
        replayed = []
        while not replayed or int(replayed[-1]["seq"]) < cursor:
            replayed.append(next(records))
        live_command = gds.send("CdhCore.cmdDisp.CMD_TEST_CMD_1", 1, 2.5, 3)
        # The record of a command is stored once the link took its bytes: its events may be stored before it.
        live = []
        while not (live_command["seq"] in [r["seq"] for r in live] and any(
                r["kind"] == EVENT and r["body"]["name"].endswith("OpCodeCompleted") for r in live)):
            live.append(next(records))
    numbers = [int(r["seq"]) for r in replayed + live]
    assert numbers == list(range(start + 1, start + 1 + len(numbers))), "the stream repeats or skips a record"
    assert int(live_command["seq"]) > cursor and live_command["seq"] in [r["seq"] for r in live]
    replayed_events = [r["seq"] for r in replayed if r["kind"] == EVENT]
    assert [e["seq"] for e in events] == replayed_events[:len(events)], "the replay differs from the record API"
    assert {COMMAND, EVENT} <= {r["kind"] for r in live}

    with gds.client.stream(kind=EVENT, after_seq=start) as stream:
        records = iter(stream)
        assert [next(records)["seq"] for _ in replayed_events] == replayed_events


def test_records_carry_what_the_framing_knows(gds):
    decoded = gds.records([EVENT, CHANNEL])
    if gds.framing == "fprime":
        assert all(not r["meta"] for r in decoded), [r for r in decoded if r["meta"]][:3]
        return
    with open(gds.dictionary) as file:
        constants = {c["qualifiedName"]: c["value"] for c in json.load(file)["constants"]}
    scid = str(constants["ComCfg.SpacecraftId"])
    assert all(r["meta"]["ccsds.scid"] == scid and r["meta"]["ccsds.vcid"] == "1" for r in decoded), decoded[:3]
    # ComCfg.Apid: FW_PACKET_LOG is 2, FW_PACKET_TELEM is 1.
    apids = {kind: {r["meta"]["ccsds.apid"] for r in decoded if r["kind"] == kind} for kind in (EVENT, CHANNEL)}
    assert apids == {EVENT: {"2"}, CHANNEL: {"1"}}
    # Events are one per Space Packet: their sequence counts have no gap.
    counts = [int(r["meta"]["ccsds.seq_count"]) for r in decoded if r["kind"] == EVENT]
    assert counts == list(range(counts[0], counts[0] + len(counts))), counts
