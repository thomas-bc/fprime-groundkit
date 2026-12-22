"""The watched directory of data products through the API of a running GDS: listed once, decoded on
demand, missing when gone. No flight software: the files are put in the directory."""
import hashlib
import json
import os
import shutil

import pytest

from dp_fixtures import DATA, EXPECTED, same_json, scratch
from lib.gds import Gds
from lib.process import wait_for

WHOLE, PACKED = DATA / "DpDemoUncompressed.fdp", DATA / "DpDemoCompressed.fdp"
DAMAGED = bytearray(WHOLE.read_bytes())
DAMAGED[-10] ^= 0xFF


def sha256(content):
    return hashlib.sha256(content).hexdigest()


@pytest.fixture(scope="module")
def gds(groundkit_bin, module_out):
    cwd = scratch(module_out, "server")
    watched = os.path.join(cwd, "watched")
    os.makedirs(watched)
    gds = Gds(groundkit_bin, cwd, "--data-products-dir", watched, "--data-products-settle-ms", "300",
              dictionary=DATA / "dictionary_ref.json")
    gds.watched = watched
    yield gds
    gds.stop()


def products(gds):
    return {p["hash"]: p for p in gds.client.data_products()}


@pytest.fixture(scope="module")
def listed(gds):
    """Five files in the watched directory, two of them equal, and a link: the four products indexed."""
    os.makedirs(f"{gds.watched}/copy")
    shutil.copy(WHOLE, f"{gds.watched}/Dp_00002576_00000010_00000020.fdp")
    shutil.copy(WHOLE, f"{gds.watched}/copy/same.fdp")
    shutil.copy(PACKED, f"{gds.watched}/compressed.fdp")
    with open(f"{gds.watched}/damaged.fdp", "wb") as file:
        file.write(DAMAGED)
    with open(f"{gds.watched}/<img src=x onerror=alert(1)>.fdp", "wb") as file:
        file.write(b"not a product")
    os.symlink(DATA / "makeU32.bin", f"{gds.watched}/link.fdp")
    return wait_for("4 products", lambda: len(products(gds)) == 4 and products(gds))


def test_tab_module_is_served_and_writes_no_markup(gds):
    (tab,) = [tab for tab in json.loads(gds.fetch("/ui/tabs")[1]) if tab["id"] == "data-products"]
    assert tab["title"] == "Data Products"
    status, module, _ = gds.fetch(tab["module"])
    assert status == 200 and b'customElements.define("data-products-tab"' in module
    assert b"unsafeHTML" not in module and b"innerHTML" not in module
    status, lit, headers = gds.fetch("/ui/lit.js")
    assert status == 200 and headers["content-type"].startswith("text/javascript") and b"LitElement" in lit


def test_equal_content_is_listed_once_and_invalid_products_with_their_error(gds, listed):
    whole, packed = sha256(WHOLE.read_bytes()), sha256(PACKED.read_bytes())
    assert sorted(s["path"] for s in listed[whole]["sources"]) == ["Dp_00002576_00000010_00000020.fdp", "copy/same.fdp"]
    assert listed[whole]["container"] == "Ref.dpDemo.DpDemoContainer" and listed[whole]["valid"] is True
    assert listed[whole]["records"] == 14 and listed[packed]["records"] == 14 and listed[packed]["proc_types"] == 1
    bad = listed[sha256(DAMAGED)]
    assert bad["valid"] is False and bad["error"].startswith("Invalid Data checksum.")
    assert sum(1 for p in listed.values() if not p["valid"]) == 2
    records = gds.client.latest("fprime.data_product", filters=["valid:eq:true"])
    assert sorted(r["entity"] for r in records) == sorted([whole, packed])


@pytest.mark.parametrize("source, expected, query", [
    (WHOLE, "DpDemoUncompressed.fdp/decode.json", ""),
    (PACKED, "DpDemoCompressed.fdp/decode.json", ""),
    (PACKED, "DpDemoCompressed.fdp/decode_no_decompression.json", "?decompress=false"),
])
def test_export_and_detail_hold_the_recorded_values(gds, listed, source, expected, query):
    product, truth = sha256(source.read_bytes()), (EXPECTED / expected).read_text()
    status, body, headers = gds.fetch(f"/api/v1/data-products/{product}/export{query}")
    assert status == 200 and same_json(body.decode(), truth)
    assert headers["content-disposition"].startswith("attachment; filename=")
    detail = gds.client.data_product(product, decompress=not query)
    assert detail["error"] is None and same_json(json.dumps(detail["decoded"]), truth)


def test_a_product_that_does_not_decode_gives_its_error(gds, listed):
    bad = sha256(DAMAGED)
    status, body, _ = gds.fetch(f"/api/v1/data-products/{bad}/export")
    assert status == 422 and json.loads(body)["error"]["code"] == "decode_failed"
    assert gds.client.data_product(bad)["error"]["message"]
    assert gds.fetch("/api/v1/data-products/0000")[0] == 404


@pytest.mark.parametrize("content", [WHOLE.read_bytes(), bytes(DAMAGED)], ids=["valid", "damaged"])
def test_raw_gives_the_bytes_that_were_indexed(gds, listed, content):
    status, body, headers = gds.fetch(f"/api/v1/data-products/{sha256(content)}/raw")
    assert status == 200 and body == content
    assert headers["content-type"] == "application/octet-stream"
    assert headers["content-disposition"].startswith("attachment; filename=")
    assert gds.fetch("/api/v1/data-products/0000/raw")[0] == 404


def test_a_removed_or_changed_file_is_missing_and_not_read(gds, listed):
    """Last in this file: it removes what the tests above read."""
    whole, packed = sha256(WHOLE.read_bytes()), sha256(PACKED.read_bytes())
    os.remove(f"{gds.watched}/compressed.fdp")
    wait_for("the removed product to be missing", lambda: products(gds)[packed]["missing"])
    for route in ("/export", "", "/raw"):
        status, body, _ = gds.fetch(f"/api/v1/data-products/{packed}{route}")
        answer = json.loads(body)["error"]
        assert answer["code"] == "missing" and (status == 404 or route == "")
    # Changed behind the index: the entry no longer names this content, so it is not read.
    os.remove(f"{gds.watched}/copy/same.fdp")
    with open(f"{gds.watched}/Dp_00002576_00000010_00000020.fdp", "ab") as file:
        file.write(b"x")
    assert gds.fetch(f"/api/v1/data-products/{whole}/export")[0] == 404
    assert gds.fetch(f"/api/v1/data-products/{whole}/raw")[0] == 404
    wait_for("the changed file to be indexed again", lambda: products(gds)[whole]["missing"] and len(products(gds)) == 5)


def test_a_product_of_a_stored_run_is_decoded_before_the_live_run_indexed_it(groundkit_bin, module_out):
    """After a restart on the same database the index of the new run has not read the file yet."""
    cwd = scratch(module_out, "stored")
    watched, product = os.path.join(cwd, "watched"), sha256(WHOLE.read_bytes())
    os.makedirs(watched)
    shutil.copy(WHOLE, f"{watched}/whole.fdp")
    options = ("--database", f"{cwd}/gds.db", "--data-products-dir", watched, "--data-products-settle-ms")
    first = Gds(groundkit_bin, cwd, *options, "300", dictionary=DATA / "dictionary_ref.json")
    try:
        wait_for("the product", lambda: product in products(first))
    finally:
        first.stop()
    # A file is indexed once it has not changed for an hour: never, in this run.
    second = Gds(groundkit_bin, cwd, *options, "3600000", dictionary=DATA / "dictionary_ref.json")
    try:
        assert products(second) == {}
        status, body, _ = second.fetch(f"/api/v1/data-products/{product}")
        detail = json.loads(body)
        assert status == 200 and detail["error"] is None, detail
        assert same_json(json.dumps(detail["decoded"]), (EXPECTED / "DpDemoUncompressed.fdp/decode.json").read_text())
        assert second.fetch(f"/api/v1/data-products/{product}/raw")[1] == WHOLE.read_bytes()
    finally:
        second.stop()
