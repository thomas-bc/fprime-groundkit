"""`fprime-gk run` against the Ref that has CfdpManager in place of FileUplink and FileDownlink
(`scripts/build-ref.sh ... cfdp`): it is commanded and sends telemetry like the stock one."""
import json
import os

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
