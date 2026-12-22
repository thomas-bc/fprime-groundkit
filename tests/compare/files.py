#!/usr/bin/env python3
"""The file packets `fprime-gk` sends to Ref and the files that go both ways, compared with the Python GDS.

The same three files are uplinked, one file and one data product are downlinked, with each ground system and
a fresh Ref. The Python uplinker is given the files in the uplink directory of fprime-gk, so the packets must be
equal whole. Runs in the virtual environment of F Prime (the Python GDS is imported). See README.md.
"""
import argparse
import hashlib
import json
import os
import random
import shutil
import signal
import socket
import subprocess
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "python"))
import scenario  # noqa: E402
from fprime_groundkit import Client  # noqa: E402

UPLINKS = [("up.bin", 100_001), ("one.bin", 1), ("empty.bin", 0)]
DOWN_SIZE = 70_003
FILE_PACKET = 3


def content(name, size):
    return random.Random(name).randbytes(size)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def read(path):
    with open(path, "rb") as file:
        return file.read()


def file_packets(stream, framing="fprime", scid=0):
    return [p for p in scenario.uplink_packets(stream, framing, scid) if int.from_bytes(p[:2], "big") == FILE_PACKET]


def product_of(ref_dir):
    return scenario.wait_for("a data product file on the Ref side", lambda: sorted(
        f for f in os.listdir(f"{ref_dir}/DpCat") if f.endswith(".fdp")), 30)[0]


def ground_name(product, python=False):
    """The name on the ground of the product, which dpCat sends as ./DpCat/<file>: the Python GDS keeps the `./`
    as `._`, a hidden file (docs/migrating-from-fprime-gds.md)."""
    return ("._DpCat_" if python else "DpCat_") + product


def prepare(out):
    """The directory Ref runs in: the file to downlink and the data product directory."""
    shutil.rmtree(out, ignore_errors=True)
    os.makedirs(f"{out}/DpCat")
    with open(f"{out}/down-source.bin", "wb") as file:
        file.write(content("down", DOWN_SIZE))


def results(args, out, proxy, down_dir, product, skip=0):
    """What is compared: the file packets sent, the files on the Ref side, the files downlinked."""
    return {
        "uplink_packets": [p.hex() for p in file_packets(proxy.uplink, args.framing, scenario.spacecraft_id(args.dictionary))][skip:],
        "ref_files": {name: digest(read(f"{out}/{name}")) for name, _ in UPLINKS},
        "downlinked": {name: [len(data), digest(data)] for name in sorted(os.listdir(down_dir))
                       if os.path.isfile(f"{down_dir}/{name}")  # not the directory of files in progress
                       for data in [read(f"{down_dir}/{name}")]},
        "product": product,
        "product_on_ref": digest(read(f"{out}/DpCat/{product}")),
        "product_size": os.path.getsize(f"{out}/DpCat/{product}"),
    }


# ---------------------------------------------------------------- the Python GDS

class HandshakeMissed(Exception):
    """The uplinker of the Python GDS stopped: it sends a packet before it notes the handshake to expect."""


class RefEnded(Exception):
    """Stock Ref ended under the Python GDS: its file uplink asserts when file packets arrive in one piece."""


def python_side(args, out, staging, attempts=5):
    """The run of the Python GDS, begun again from a new Ref when its uplinker missed a handshake or Ref ended.

    `FileUplinker.send` (fprime_gds/common/files/uplinker.py) hands the packet to the encoder and only then
    sets the handshake it expects; the handshake of a start packet (sent from the queue thread) can return
    in between, is ignored, nothing more is sent and the file ends as TIMEOUT after 20 s. No fprime-gk process is
    part of this.
    """
    for attempt in range(1, attempts + 1):
        try:
            return python_once(args, out, staging)
        except (HandshakeMissed, RefEnded) as missed:
            print(f"  note: Python GDS, attempt {attempt}: {missed}", flush=True)
            if attempt == attempts:
                raise


def python_once(args, out, staging):
    from fprime_gds.executables.cli import ConfigDrivenParser, StandardPipelineParser

    prepare(out)
    gds_port, tts_port = scenario.free_port(), scenario.free_port()
    shared = ["--dictionary", args.dictionary, "--no-zmq", "--tts-port", str(tts_port), "--tts-addr", "127.0.0.1",
              "--file-storage-directory", f"{out}/files"]
    gds = scenario.start(
        [shutil.which("fprime-gds"), "-n", "-g", "none", "--ip-address", "127.0.0.1", "--ip-port", str(gds_port),
         "--framing-selection", "fprime" if args.framing == "fprime" else "space-packet-space-data-link", "--logs", f"{out}/gds-logs", *shared],
        f"{out}/gds.log",
    )
    ref = pipeline = None
    try:
        scenario.wait_for("the Python GDS link port",
                          lambda: socket.create_connection(("127.0.0.1", gds_port)).close() or True)
        proxy = scenario.Proxy(gds_port)
        parsed, _, _ = ConfigDrivenParser.parse_known_args(
            [StandardPipelineParser], arguments=[*shared, "--logs", f"{out}/client-logs"], client=True)
        pipeline = StandardPipelineParser.pipeline_factory(parsed)
        ref = scenario.start_ref(args.ref, proxy, out)
        scenario.wait_for("telemetry", lambda: pipeline.histories.channels.retrieve())
        uplinker, downlinker = pipeline.files.uplinker, pipeline.files.downlinker

        for name, size in UPLINKS:
            os.makedirs(staging, exist_ok=True)
            with open(f"{staging}/{name}", "wb") as file:
                file.write(content(name, size))
            uplinker.enqueue(f"{staging}/{name}", name)

            def uplinked():
                states = [f["state"] for f in uplinker.current_files() if f["destination"] == name]
                if "TIMEOUT" in states:
                    raise HandshakeMissed(f"the uplink of {name} ended as TIMEOUT")
                return "FINISHED" in states

            scenario.wait_for(f"the uplink of {name}", uplinked, 60)

        def downlinked(name):
            return [f for f in downlinker.current_files()
                    if os.path.basename(f["destination"]) == name and f["state"] == "FINISHED"]

        pipeline.send_command("FileHandling.fileDownlink.SendFile", ["down-source.bin", "down.bin"])
        scenario.wait_for("the downlink of down.bin", lambda: downlinked("down.bin"), 60)
        def event(name):
            return [e for e in pipeline.histories.events.retrieve() if e.template.get_full_name().endswith(name)]

        pipeline.send_command("DataProducts.dpCat.BUILD_CATALOG", [])
        scenario.wait_for("the catalog", lambda: event("dpCat.CatalogBuildComplete"))
        pipeline.send_command("Ref.dpDemo.Dp", ["IMMEDIATE", "10", "PROC_TYPE_NONE"])
        scenario.wait_for("the data product in the catalog", lambda: event("dpCat.DpFileAdded"))
        product = product_of(out)
        pipeline.send_command("DataProducts.dpCat.START_XMIT_CATALOG", ["NO_WAIT", "false"])
        scenario.wait_for("the downlink of the data product", lambda: downlinked(ground_name(product, python=True)), 60)
        found = results(args, out, proxy, f"{out}/files/fprime-downlink", product)
        return found
    except TimeoutError as timeout:
        if ref and ref.poll() is not None:
            raise RefEnded(f"{timeout}; Ref ended with {ref.returncode}") from timeout
        raise
    finally:
        try:
            if pipeline:
                pipeline.disconnect()
        finally:
            for process in (ref, gds):
                if process:
                    scenario.stop(process)
                    try:  # the comm process of the Python GDS outlives its parent otherwise
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass


# ---------------------------------------------------------------- fprime-gk

def rust_side(args, out, store):
    prepare(out)
    http, link = scenario.free_port(), scenario.free_port()
    url = f"http://127.0.0.1:{http}"
    gds = scenario.start(
        [args.fprime_gk, "run", "--framing", args.framing, "--logs", f"{out}/logs", "--dictionary", args.dictionary,
         "--bind", f"127.0.0.1:{http}", "--comm-tcp-address", f"127.0.0.1:{link}", "--files-directory", store],
        f"{out}/fprime-gk.log",
    )
    ref = None
    try:
        client = Client(url, check_version=False)
        scenario.wait_for("fprime-gk", client.version)
        proxy = scenario.Proxy(link)
        ref = scenario.start_ref(args.ref, proxy, out)
        scenario.wait_for("telemetry", lambda: list(client.records("fprime.channel", limit=1)))
        os.makedirs(f"{out}/local")

        def event(name, after):
            return scenario.wait_for(f"the event {name}", lambda: [
                r for r in client.records("fprime.event", after_seq=after) if r["body"]["name"].endswith(name)], 60)[0]

        for name, size in UPLINKS:
            with open(f"{out}/local/{name}", "wb") as file:
                file.write(content(name, size))
            subprocess.run([args.fprime_gk, "file-uplink", "--url", url, f"local/{name}", name], check=True, cwd=out, timeout=120)
        after = client.cursor()
        client.send_command("FileHandling.fileDownlink.SendFile", ["down-source.bin", "down.bin"])
        client.send_command("DataProducts.dpCat.BUILD_CATALOG", [])
        event("dpCat.CatalogBuildComplete", after)
        client.send_command("Ref.dpDemo.Dp", ["IMMEDIATE", 10, "PROC_TYPE_NONE"])
        product = os.path.basename(event("dpCat.DpFileAdded", after)["body"]["args"]["file"])
        client.send_command("DataProducts.dpCat.START_XMIT_CATALOG", ["NO_WAIT", False])
        for name in ("down.bin", ground_name(product)):
            scenario.wait_for(f"the downlink of {name}", lambda: [
                t for t in client.downlinks() if t["name"] == name and t["state"] == "finished"], 60)
        return results(args, out, proxy, f"{store}/downlink", product)
    finally:
        for process in (ref, gds):
            if process:
                scenario.stop(process)


def named(packet, directory):
    """A start packet with the name of the file as its source, in place of its path in `directory`."""
    at = packet.find(directory.encode())
    if at < 1:
        return packet
    return packet[:at - 1] + bytes([packet[at - 1] - len(directory.encode())]) + packet[at + len(directory.encode()):]


def main():
    parser = argparse.ArgumentParser()
    for name in ("fprime-gk", "ref", "dictionary", "out"):
        parser.add_argument(f"--{name}", required=True)
    parser.add_argument("--framing", choices=["ccsds", "fprime"], default="ccsds", help="the framing Ref was built with")
    args = parser.parse_args()
    store = f"{args.out}/store"
    shutil.rmtree(args.out, ignore_errors=True)

    python = python_side(args, f"{args.out}/python", f"{store}/uplink")
    rust = rust_side(args, f"{args.out}/rust", store)
    json.dump({"python": python, "rust": rust}, open(f"{args.out}/results.json", "w"), indent=1)
    expected = {name: digest(content(name, size)) for name, size in UPLINKS}
    # One intended difference: the source of a start packet is the name of the file, where the Python GDS sends
    # the path it read the file from.
    python["uplink_packets"] = [named(bytes.fromhex(p), f"{store}/uplink/").hex() for p in python["uplink_packets"]]
    assert python["uplink_packets"] == rust["uplink_packets"], "the file packets differ from the Python GDS"
    assert python["ref_files"] == rust["ref_files"] == expected
    assert python["downlinked"]["down.bin"] == rust["downlinked"]["down.bin"] == [DOWN_SIZE, digest(content("down", DOWN_SIZE))]
    assert python["product_size"] == rust["product_size"]
    product = rust["product"]
    assert python["downlinked"][ground_name(python["product"], python=True)][0] == python["product_size"]
    assert rust["downlinked"][ground_name(product)] == [rust["product_size"], rust["product_on_ref"]]
    print(f"  ok: the {len(rust['uplink_packets'])} file packets are those of the Python GDS but for the source of a start packet "
          f"({sum(len(p) // 2 for p in rust['uplink_packets'])} bytes); the files up and down are the same with both")


if __name__ == "__main__":
    main()
