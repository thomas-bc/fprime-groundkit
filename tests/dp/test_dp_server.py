"""The watched directory of data products through the API of a running GDS: listed once, decoded on
demand, missing when gone. No flight software: the files are put in the directory."""
import concurrent.futures
import hashlib
import json
import os
import shutil
import struct
import zlib

import pytest

from dp_fixtures import DATA, EXPECTED, same_json, scratch
from lib.gds import Gds
from lib.process import wait_for

WHOLE, PACKED = DATA / "DpDemoUncompressed.fdp", DATA / "DpDemoCompressed.fdp"
DAMAGED = bytearray(WHOLE.read_bytes())
DAMAGED[-10] ^= 0xFF


BOOLEAN = struct.pack(">I", 2579) + b"\x00"  # one record Ref.dpDemo.BooleanRecord


def product(data, proc_types=0, seconds=10):
    """A product of dictionary_ref.json (16-bit sizes, 32 bytes of user data) around `data`."""
    header = struct.pack(">HIIHBIIB", 9, 2576, 1, 2, 0, seconds, 20, proc_types) + bytes(32)
    header += struct.pack(">BH", 0, len(data))
    header += struct.pack(">I", zlib.crc32(header))
    return header + data + struct.pack(">I", zlib.crc32(data))


def compressed_booleans(count):
    """`count` boolean records in one zlib compression record: 1 KiB of file for 100,000 of them."""
    payload = b"\x01" + zlib.compress(BOOLEAN * count, 9)
    return product(struct.pack(">IH", 68157440, len(payload)) + payload, proc_types=1)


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
    options = ("--database", f"{cwd}/gk-run.db", "--data-products-dir", watched, "--data-products-settle-ms")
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


def watching(groundkit_bin, module_out, name, *options):
    cwd = scratch(module_out, name)
    watched = os.path.join(cwd, "watched")
    os.makedirs(watched)
    gds = Gds(groundkit_bin, cwd, "--data-products-dir", watched, "--data-products-settle-ms", "300", *options,
              dictionary=DATA / "dictionary_ref.json")
    gds.watched = watched
    return gds


def test_a_product_with_more_records_than_the_limit_is_listed_with_the_error(groundkit_bin, module_out):
    gds = watching(groundkit_bin, module_out, "records", "--data-products-max-records", "1000")
    try:
        within, beyond = compressed_booleans(1000), compressed_booleans(1001)
        for name, content in (("within.fdp", within), ("beyond.fdp", beyond)):
            with open(f"{gds.watched}/{name}", "wb") as file:
                file.write(content)
        listed = wait_for("2 products", lambda: len(products(gds)) == 2 and products(gds))
        assert listed[sha256(within)]["valid"] is True and listed[sha256(within)]["records"] == 1000
        message = "Data product has more than 1000 records (--data-products-max-records)"
        assert listed[sha256(beyond)]["valid"] is False and listed[sha256(beyond)]["error"] == message
        assert gds.client.data_product(sha256(beyond))["error"] == {"code": "decode_failed", "message": message}
        assert gds.fetch(f"/api/v1/data-products/{sha256(beyond)}/export")[0] == 422
        # The records inside the compression record are not opened: it is one record.
        assert len(gds.client.data_product(sha256(beyond), decompress=False)["decoded"]["Records"]) == 1
    finally:
        gds.stop()


def test_other_requests_are_answered_while_products_are_decoded(groundkit_bin, module_out):
    """More products are decoded at once than there are threads serving requests."""
    gds = watching(groundkit_bin, module_out, "decoding")
    try:
        content = compressed_booleans(20_000)
        with open(f"{gds.watched}/long.fdp", "wb") as file:
            file.write(content)
        wait_for("the product", lambda: products(gds))
        clients = os.cpu_count() + 2

        def detail(_):
            return gds.fetch(f"/api/v1/data-products/{sha256(content)}")[0]

        with concurrent.futures.ThreadPoolExecutor(clients) as pool:
            pending = [pool.submit(detail, n) for n in range(clients)]
            answered = 0
            while not any(request.done() for request in pending):
                assert gds.fetch("/api/v1/version")[0] == 200
                answered += 1
            assert [request.result() for request in pending] == [200] * clients
        assert answered >= 5, f"{answered} other requests answered before the first of {clients} products was decoded"
    finally:
        gds.stop()


def test_every_product_is_listed_beyond_one_page_of_records(groundkit_bin, module_out):
    gds = watching(groundkit_bin, module_out, "many")
    try:
        count = 10_050  # a page of records is 10,000 at most
        for n in range(count):
            with open(f"{gds.watched}/Dp_2576_{n}_20.fdp", "wb") as file:
                file.write(product(BOOLEAN, seconds=n))

        def indexed():
            first = gds.client.get("records/latest", kind="fprime.data_product", limit=10_000)
            rest = gds.client.get("records/latest", kind="fprime.data_product", limit=10_000, after_seq=first["next"])
            return len(first["records"]) + len(rest["records"])

        wait_for("every product indexed", lambda: indexed() == count, timeout=120)
        listed = products(gds)
        assert len(listed) == count and len(gds.client.data_products()) == count
        assert all(len(p["sources"]) == 1 for p in listed.values())
    finally:
        gds.stop()
