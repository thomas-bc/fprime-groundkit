"""What the browser checks share: a GDS with `Ref` connected, and a page of it that reports script errors."""
import os

import pytest

from lib.gds import flight
from pages import open_page

DOWN_SOURCE = bytes(range(256)) * 20


def with_ref(binary, ref_bin, dictionary, out, *options):
    """`binary` with Ref connected. `gds.ref_dir` is where Ref runs: its files and its data products."""
    ref_dir = f"{out}/ref"
    os.makedirs(f"{ref_dir}/DpCat")
    with open(f"{ref_dir}/down-source.bin", "wb") as file:
        file.write(DOWN_SOURCE)
    return flight(binary, ref_bin, dictionary, out, "--files-directory", f"{out}/files",
                  "--data-products-dir", f"{out}/files/downlink", *options, ref_dir=ref_dir)


@pytest.fixture(scope="module")
def gds(groundkit_bin, ref_bin, dictionary, module_out):
    """One GDS and one Ref for the tests of a file."""
    with with_ref(groundkit_bin, ref_bin, dictionary, module_out) as gds:
        yield gds


@pytest.fixture
def problems():
    """The script errors and console errors of the page."""
    return []


@pytest.fixture
def page(browser, gds, problems):
    """A new page of the GDS, ready. The test fails when the page had a script error."""
    page = open_page(browser, gds.url, problems)
    yield page
    page.context.close()
    # The browser logs each request the GDS refuses (422); that is no error of the page.
    errors = [problem for problem in problems if "status of 422" not in problem]
    assert not errors, errors
