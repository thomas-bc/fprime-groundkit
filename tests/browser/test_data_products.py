"""The Data Products tab: a product Ref writes and sends down is listed, decoded and downloaded."""
import json

from playwright.sync_api import expect

from pages import show


def test_a_product_ref_downlinks_is_listed_decoded_filtered_and_downloaded(page, gds):
    """The directory of downlinked files is the watched directory of the data products."""
    show(page, "downlink")
    downlink = page.locator("groundkit-downlink")
    product = gds.downlink_data_product()
    expect(downlink.locator("tr", has_text=product).first).to_contain_text("finished", timeout=30000)
    show(page, "data-products")
    products = page.locator("data-products-tab")
    row = products.locator("#products-table tbody tr")
    expect(row).to_have_count(1, timeout=30000)
    # The table of every tab: its filter, its columns, its export.
    assert [products.locator(f"#products-{part}").count() for part in ("filter", "columns", "position", "export")] == [1] * 4
    row.click()
    expect(products.locator(".panel table.tree tr").first).to_be_visible(timeout=30000)
    assert products.locator(".bad").count() == 0, products.locator(".bad").all_text_contents()
    # The records, one row each; the filter keeps the rows that hold its text.
    records = products.locator("table.records tbody tr")
    assert products.locator("table.records th").all_text_contents() == ["#", "Record", "Id", "Value"]
    count = records.count()
    names = products.locator("table.records tbody td:nth-child(2)").all_text_contents()
    assert count > 1 and len(set(names)) == count, names
    products.locator(".record-filter").fill(names[0])
    expect(records).to_have_count(names.count(names[0]))
    products.locator(".record-filter").fill("")
    expect(records).to_have_count(count)
    # The file as Ref wrote it, and the decoded JSON.
    with page.expect_download() as download:
        products.locator("a.raw").click()
    sent = open(f"{gds.ref_dir}/DpCat/{product}", "rb").read()
    # The name is the one of the downlinked file, which holds the directory of the flight side.
    assert download.value.suggested_filename.endswith(product) and open(download.value.path(), "rb").read() == sent
    with page.expect_download() as download:
        products.locator("a.export").click()
    exported = json.load(open(download.value.path()))
    assert download.value.suggested_filename.endswith(product.replace(".fdp", ".json")) and len(exported["Records"]) == count
