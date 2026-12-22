"""What every check gets: the binaries, an output directory of its own, and its level.

A check is `fast` unless it asks for `Ref` or the environment of F Prime (`ref`): `pytest -m fast`, `-m ref`, as `scripts/check.sh` runs them.
"""
import os
import re
import shutil
import signal
import sys
from pathlib import Path

import pytest

from lib import process

ROOT = Path(__file__).resolve().parent.parent
REF = "TestDeploymentsProject/build-artifacts/Linux/Ref"


def pytest_collection_modifyitems(items):
    for item in items:
        names = getattr(item, "fixturenames", ())
        level = "ref" if {"ref_bin", "ref_fprime_bin", "ref_cfdp_bin", "fprime_venv"} & set(names) else "fast"
        item.add_marker(level)


def pytest_configure(config):
    # A run that is ended from outside still stops what it started (`process.stop_all`, at exit).
    for number in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, lambda number, _: sys.exit(128 + number))


def pytest_sessionfinish():
    process.stop_all()


def _built(variable, default, how):
    path = Path(os.environ.get(variable) or ROOT / default).resolve()
    if not path.exists():
        pytest.fail(f"{path} is not there: {how} (or set {variable})", pytrace=False)
    return str(path)


@pytest.fixture(scope="session")
def groundkit_bin():
    return _built("FPRIME_GK", "target/debug/fprime-gk", "cargo build --workspace")


@pytest.fixture(scope="session")
def browser_gds_bin():
    """The GDS of examples/browser-gds: the stock plugins and two that the browser checks need."""
    return _built("BROWSER_GDS", "target/debug/browser-gds", "cargo build --workspace")


@pytest.fixture(scope="session")
def ref_bin():
    """Stock `Ref` (CCSDS framing, the default of fprime-gk), built by `scripts/build-ref.sh`."""
    return _built("REF_BIN", f"target/ref-ccsds/{REF}/bin/Ref", "scripts/check.sh ref builds it")


@pytest.fixture(scope="session")
def ref_fprime_bin():
    """`Ref` built with F Prime framing."""
    return _built("REF_FPRIME_BIN", f"target/ref/{REF}/bin/Ref", "scripts/check.sh ref builds it")


@pytest.fixture(scope="session")
def ref_cfdp_bin():
    """`Ref` built with CfdpManager in place of FileUplink and FileDownlink (CCSDS framing)."""
    return _built("REF_CFDP_BIN", f"target/ref-cfdp/{REF}/bin/Ref", "scripts/check.sh ref builds it")


def _dictionary(binary):
    return str(Path(binary).parent.parent / "dict" / "RefTopologyDictionary.json")


@pytest.fixture(scope="session")
def dictionary(ref_bin):
    """The dictionary of the `Ref` that was built: the two are of one F Prime, whichever it is."""
    return _dictionary(ref_bin)


@pytest.fixture(scope="session")
def dictionary_kept():
    """A dictionary of stock `Ref` kept in the tree, for a check that runs no `Ref` and so is `fast`. It is
    of the F Prime it was copied from, and need not be the one of the `Ref` that was built."""
    return str(ROOT / "fixtures" / "dictionary" / "RefTopologyDictionary.json")


@pytest.fixture(scope="session")
def dictionary_fprime(ref_fprime_bin):
    return _dictionary(ref_fprime_bin)


@pytest.fixture(scope="session")
def dictionary_cfdp(ref_cfdp_bin):
    return _dictionary(ref_cfdp_bin)


@pytest.fixture(scope="session")
def fprime_venv():
    """The virtual environment of F Prime, which has `fprime-seqgen`."""
    default = Path(os.environ["FPRIME"]) / "fprime-venv" if os.environ.get("FPRIME") else "no-fprime"
    return _built("FPRIME_VENV", default, "set FPRIME to an fprime checkout with its fprime-venv")


def _fresh(*parts):
    base = Path(os.environ.get("CHECK_OUT") or ROOT / "target" / "check").resolve()
    out = base.joinpath(*[re.sub(r"[^\w.-]+", "_", part) for part in parts])
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    return str(out)


def _module(request):
    return Path(request.node.path).relative_to(ROOT).with_suffix("").parts


@pytest.fixture
def out(request):
    """An empty directory for what this test writes: target/check/<test file>/<test>."""
    return _fresh(*_module(request), request.node.name)


@pytest.fixture(scope="module")
def module_out(request):
    """An empty directory for what the fixtures of this file write: target/check/<test file>/shared."""
    return _fresh(*_module(request), "shared")
