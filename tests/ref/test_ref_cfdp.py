"""`fprime-gk run` against the Ref that has CfdpManager in place of FileUplink and FileDownlink
(`scripts/build-ref.sh ... cfdp`): it is commanded and sends telemetry like the stock one."""
import json
import os
import random

import pytest

from fprime_groundkit import TestApi
from lib.gds import EVENT, flight
from lib.process import wait_for

CFDP = "FileHandlingCfdp.cfdpManager"


def test_cfdp_ref_takes_commands_and_has_the_commands_of_cfdp_manager(groundkit_bin, ref_cfdp_bin, dictionary_cfdp, out):
    with open(dictionary_cfdp) as file:
        commands = {command["name"] for command in json.load(file)["commands"]}
    assert {f"{CFDP}.SendFile", f"{CFDP}.CancelTransaction"} <= commands
    assert not [name for name in commands if ".fileUplink." in name or ".fileDownlink." in name]

    with flight(groundkit_bin, ref_cfdp_bin, dictionary_cfdp, out) as gds:
        start = gds.client.cursor()
        gds.send("CdhCore.cmdDisp.CMD_NO_OP")
        wait_for("the command to complete", lambda: [
            r for r in gds.records(EVENT, after_seq=start) if r["body"]["name"].endswith("OpCodeCompleted")])
        assert any(command["name"] == f"{CFDP}.SendFile" for command in gds.client.dictionary()["commands"])
        assert not gds.records(["gds.decode_error", "gds.unknown_packet", "raw.discarded"])
        gds.healthy()


def test_cfdp_ref_sends_a_data_product_down_through_cfdp_manager(groundkit_bin, ref_cfdp_bin, dictionary_cfdp, out):
    with flight(groundkit_bin, ref_cfdp_bin, dictionary_cfdp, out) as gds:
        start = gds.client.cursor()
        # Class 2 by default, which needs answers GroundKit does not give yet.
        gds.send(f"{CFDP}.FILEINDEFAULTCLASS_PRM_SET", "CLASS_1")
        name = gds.downlink_data_product()
        sent = gds.wait_for_event("cfdpManager.TxFileTransferCompleted", start)
        assert os.path.basename(sent["body"]["args"]["srcFile"]) == name, sent
        gds.wait_for_event("dpCat.CatalogXmitCompleted", start)


# File transfer over CFDP class 1 (`--files-protocol cfdp`): the files plugin against CfdpManager.

# One byte, one File Data PDU of the 981 bytes CfdpManager sends, one byte more, and many PDUs.
SIZES = [11, 981, 982, 300_000]


def content(name, size):
    return random.Random(name).randbytes(size)


def write(path, data):
    with open(path, "wb") as file:
        file.write(data)


def read(path):
    with open(path, "rb") as file:
        return file.read()


@pytest.fixture(scope="module")
def cfdp(groundkit_bin, ref_cfdp_bin, dictionary_cfdp, module_out):
    """A GDS that transfers files by CFDP and Ref, both run in `module_out`: the files of Ref are there."""
    with flight(groundkit_bin, ref_cfdp_bin, dictionary_cfdp, module_out, "--files-protocol", "cfdp",
                "--files-directory", f"{module_out}/store") as gds:
        gds.store = f"{module_out}/store"
        yield gds
        # Nothing of the transfers was reported as wrong, and every packet was decoded.
        assert not gds.records(["fprime.file.problem", "gds.decode_error", "gds.unknown_packet"])
        assert not os.listdir(f"{gds.store}/downlink/.partial")
        gds.healthy()


def uplinks(gds, name):
    return [f for f in gds.client.get("files/uplink")["files"] if f["name"] == name]


@pytest.mark.parametrize("size", [0] + SIZES)
def test_cfdp_file_uplink_writes_the_file_on_the_flight_side(cfdp, size):
    name = f"up-{size}.bin"
    write(f"{cfdp.out}/{name}", content(name, size))
    start = cfdp.client.cursor()
    done = cfdp.cli("file-uplink", name, f"flight-{name}")
    # The command line followed its transfer, which the event of CfdpManager for its transaction ended.
    assert "Flight software confirmed receipt" in done.stdout and "RxFileTransferCompleted" in done.stdout, done.stdout
    assert [f["state"] for f in uplinks(cfdp, name)] == ["finished"]
    received = cfdp.wait_for_event("cfdpManager.RxFileTransferCompleted", start)["body"]["args"]
    assert (received["cfdpClass"], received["srcEid"], received["destEid"], received["fileSize"]) == ("CLASS_1", 100, 42, size)
    assert read(f"{cfdp.ref_dir}/flight-{name}") == content(name, size)


def test_the_python_client_sees_a_cfdp_uplink_complete(cfdp):
    """By the end of its own uplink: a file queued before it is received, and says nothing of it."""
    name = "python-up.bin"
    write(f"{cfdp.out}/{name}", content(name, 700))
    with TestApi(cfdp.url) as api:
        api.uplink_file(f"{cfdp.out}/{name}", "flight-before.bin")
        assert not api.uplink_file_and_await_completion(f"{cfdp.out}/{name}", f"nodir/{name}", timeout=30)
        assert [f["state"] for f in uplinks(cfdp, name)] == ["finished", "failed"]
        assert api.uplink_file_and_await_completion(f"{cfdp.out}/{name}", f"flight-{name}", timeout=30)
    assert read(f"{cfdp.ref_dir}/flight-{name}") == content(name, 700)


def test_cfdp_uplinks_queued_together_all_arrive(cfdp):
    """More files than CfdpManager starts receiving in one second (5): the queue spaces them."""
    names = [f"many-{n}.bin" for n in range(8)]
    for name in names:
        write(f"{cfdp.out}/{name}", content(name, 2000))
        cfdp.cli("files", "upload", name, "--destination", f"flight-{name}", "--no-wait")
    for name in names:
        wait_for(f"the uplink of {name}", lambda: [f["state"] for f in uplinks(cfdp, name)] == ["finished"], 60)
        assert read(f"{cfdp.ref_dir}/flight-{name}") == content(name, 2000)


def send_file(gds, source, destination):
    gds.send(f"{CFDP}.SendFile", 0, 100, "CLASS_1", "KEEP", 0, source, destination)


def downlinked(gds, name):
    return [t for t in gds.client.get("files/downlink")["transfers"] if t["name"] == name]


@pytest.mark.parametrize("size", SIZES)
def test_cfdp_send_file_gives_the_file_in_the_downlink_directory(cfdp, size):
    name = f"down-{size}.bin"
    write(f"{cfdp.ref_dir}/{name}", content(name, size))
    send_file(cfdp, name, f"ground-{name}")
    transfer = wait_for(f"the downlink of {name}", lambda: [
        t for t in downlinked(cfdp, f"ground-{name}") if t["state"] != "transferring"], 60)[0]
    assert (transfer["state"], transfer["size"], transfer["done"], transfer["source"]) == ("finished", size, size, name), transfer
    assert read(f"{cfdp.store}/downlink/ground-{name}") == content(name, size)
    assert cfdp.fetch(f"/api/v1/files/downlink/ground-{name}")[1] == content(name, size)


def test_cfdp_downlinks_commanded_together_both_arrive(cfdp):
    names = ["pair-a.bin", "pair-b.bin"]
    for name in names:
        write(f"{cfdp.ref_dir}/{name}", content(name, 150_000))
    for name in names:
        send_file(cfdp, name, f"ground-{name}")
    for name in names:
        wait_for(f"the downlink of {name}", lambda: [
            t for t in downlinked(cfdp, f"ground-{name}") if t["state"] == "finished"], 60)
        assert read(f"{cfdp.store}/downlink/ground-{name}") == content(name, 150_000)


def test_cfdp_ref_refuses_to_send_an_empty_file_and_the_ground_reports_nothing(cfdp):
    """CfdpManager does not downlink a file of no bytes (`TxZeroLengthFile`): no PDU, so no transfer."""
    write(f"{cfdp.ref_dir}/down-0.bin", b"")
    start, before = cfdp.client.cursor(), len(cfdp.client.get("files/downlink")["transfers"])
    send_file(cfdp, "down-0.bin", "ground-down-0.bin")
    cfdp.wait_for_event("cfdpManager.TxZeroLengthFile", start)
    cfdp.wait_for_event("cfdpManager.TxFileTransferFailed", start)
    assert len(cfdp.client.get("files/downlink")["transfers"]) == before
    assert not cfdp.records(["fprime.file.problem", "gds.decode_error"], after_seq=start)
