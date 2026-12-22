"""What the file checks share: contents made from a name, and a GDS with Ref whose files are in the check's directory."""
import contextlib
import hashlib
import os
import random

from lib import wire
from lib.gds import flight
from lib.process import wait_for

DOWN_SIZE = 70_003


def content(name, size):
    return random.Random(name).randbytes(size)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def read(path):
    with open(path, "rb") as file:
        return file.read()


def write(path, data):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as file:
        file.write(data)


def prepare(out):
    """The directory Ref runs in: the file to downlink and the data product directory."""
    os.makedirs(f"{out}/DpCat", exist_ok=True)
    write(f"{out}/down-source.bin", content("down", DOWN_SIZE))


@contextlib.contextmanager
def files_gds(fprime_gk, ref_bin, dictionary, out, *options, framing="ccsds"):
    """A GDS and a Ref behind a proxy, both in `out`; `gds.store` holds the uplink and downlink files."""
    prepare(out)
    with flight(fprime_gk, ref_bin, dictionary, out, "--framing", framing, "--files-directory", f"{out}/store", *options,
                proxied=True) as gds:
        gds.store, gds.framing, gds.scid = f"{out}/store", framing, wire.spacecraft_id(dictionary)
        yield gds


def file_packets(gds):
    """The file packets the GDS sent, as they are on the link."""
    return [p for p in wire.uplink_packets(gds.proxy.uplink, gds.framing, gds.scid)
            if int.from_bytes(p[:2], "big") == wire.FILE_PACKET]


def uplink(gds, name):
    """The newest uplink of that name."""
    return [f for f in gds.client.get("files/uplink")["files"] if f["name"] == name][-1]


def downlinked(gds, name, state="finished"):
    return [f for f in gds.client.get("files/downlink")["transfers"] if f["name"] == name and f["state"] == state]


def upload(gds, local, *options):
    """`fprime-gk files upload`, without waiting for the receipt of the flight side."""
    return gds.cli("files", "upload", local, *options, "--no-wait")


def finished(gds, name, timeout=60):
    return wait_for(f"the uplink of {name}", lambda: uplink(gds, name)["state"] == "finished" and uplink(gds, name), timeout)
