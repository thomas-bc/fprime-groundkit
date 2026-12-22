"""The pytest plugin of `fprime_groundkit` next to the one of the Python GDS (`fprime-gds`, the real package, from
the environment of F Prime): pytest runs, and the names both know are those of the Python GDS unless it is off."""
import os
import re
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
PLAIN = "def test_one():\n    pass\n"
# The Python GDS refuses a severity that is not of its own class.
SEVERITY = """
from fprime_gds.common.testing_fw.api import IntegrationTestAPI
from fprime_gds.common.utils.event_severity import EventSeverity

def test_severity():
    api = IntegrationTestAPI.__new__(IntegrationTestAPI)
    assert api.get_event_pred(severity=EventSeverity.FATAL)
"""


@pytest.fixture
def run(fprime_venv, out, monkeypatch):
    """pytest of the environment of F Prime, in a project of one test, with `fprime_groundkit` installed too."""
    site = Path(out) / "site"
    subprocess.run([f"{fprime_venv}/bin/python", "-c", "import fprime_gds, pytest"], check=True)
    info = site / "fprime_groundkit-0.1.0.dist-info"
    info.mkdir(parents=True)
    (info / "METADATA").write_text("Metadata-Version: 2.1\nName: fprime-groundkit\nVersion: 0.1.0\n")
    (info / "entry_points.txt").write_text("[pytest11]\nfprime_groundkit.pytest_plugin = fprime_groundkit.pytest_plugin\n")
    (site / "fprime_groundkit").symlink_to(ROOT / "python" / "fprime_groundkit")
    project = Path(out) / "project"
    project.mkdir()
    monkeypatch.delenv("PYTEST_DISABLE_PLUGIN_AUTOLOAD", raising=False)
    packages = next(Path(fprime_venv).glob("lib/python*/site-packages"))

    def run(first, test, *options):
        (project / "test_project.py").write_text(test)
        path = [site, packages] if first == "groundkit" else [packages, site]
        monkeypatch.setenv("PYTHONPATH", os.pathsep.join(map(str, path)))
        done = subprocess.run([f"{fprime_venv}/bin/python", "-m", "pytest", "-p", "no:cacheprovider", *options],
                              cwd=project, capture_output=True, text=True)
        assert done.returncode == 0, done.stdout + done.stderr
        return done.stdout

    return run


@pytest.mark.parametrize("first", ["groundkit", "python_gds"])
def test_pytest_runs_with_the_plugin_of_the_python_gds(run, first):
    run(first, PLAIN)
    run(first, PLAIN, "-p", "fprime_groundkit.pytest_plugin")
    run(first, SEVERITY, "--groundkit-url", "http://127.0.0.1:1", "--dictionary", "d.json", "--deployment-config", "c.json")
    run(first, PLAIN, "-p", "no:fprime_test_api", "--dictionary", "d.json", "--deployment-config", "c.json")


@pytest.mark.parametrize("first", ["groundkit", "python_gds"])
def test_the_fixture_is_the_one_of_the_python_gds_unless_its_plugin_is_off(run, first):
    owner = r"^fprime_test_api -- \S*{}\.py"
    assert re.search(owner.format("pytest_integration"), run(first, PLAIN, "--fixtures"), re.M)
    assert re.search(owner.format("pytest_plugin"), run(first, PLAIN, "--fixtures", "-p", "no:fprime_test_api"), re.M)
