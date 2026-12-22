import pytest

from fake_gds import FakeGds
from fprime_groundkit import TestApi


@pytest.fixture
def gds():
    fake = FakeGds()
    yield fake
    fake.close()


@pytest.fixture
def api(gds, tmp_path):
    """A `TestApi` connected to the fake GDS, with its test log in `tmp_path`."""
    with TestApi(gds.url, logpath=tmp_path) as api:
        yield api
