"""The pytest plugin of `fprime_groundkit` next to the one of the Python GDS (`fprime-gds`, the real package, from
the environment of F Prime): pytest runs, and the names both know are those of the Python GDS unless it is off."""
import os
import re
import subprocess
from pathlib import Path

import pytest

from lib.gds import Gds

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
# The enumerations of the Python GDS equal no value of `groundkit_api`; its times and the names of its constants do.
ENUMERATIONS = """
import pytest
from fprime_gds.common.models.serialize.enum_type import EnumType
from fprime_gds.common.models.serialize.time_type import TimeType
from fprime_gds.common.testing_fw import predicates as theirs
from fprime_gds.common.utils.event_severity import EventSeverity as Theirs
from fprime_groundkit import EventSeverity, predicates

@pytest.mark.parametrize("package", [theirs, predicates])
def test_enumerations(groundkit_api, package):
    assert Theirs is not EventSeverity
    choice = EnumType.construct_type("Ref.Choice", {"RED": 0, "BLUE": 1})("RED")
    for pred in (package.equal_to(Theirs.FATAL), package.not_equal_to(Theirs.FATAL), package.is_a_member_of([Theirs.FATAL]),
                 package.invert(package.satisfies_all([package.equal_to(Theirs.FATAL)]))):
        with pytest.raises(TypeError, match="fprime_groundkit.EventSeverity.FATAL"):
            groundkit_api.assert_event_count(0, groundkit_api.get_event_pred(severity=pred))
    with pytest.raises(TypeError, match="'RED'"):
        groundkit_api.get_event_pred(args=package.args_predicate([choice]))
    groundkit_api.assert_event_count(0, groundkit_api.get_event_pred(
        args=package.args_predicate(["RED"]), severity=package.equal_to(EventSeverity.FATAL),
        time_pred=package.greater_than(TimeType(2, 0, 1, 0))))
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


def test_an_enumeration_of_the_python_gds_in_a_predicate_is_refused(run, groundkit_bin, dictionary_kept, out):
    gds = Gds(groundkit_bin, f"{out}/gds", dictionary=dictionary_kept)
    try:
        run("groundkit", ENUMERATIONS, "--groundkit-url", gds.url)
    finally:
        gds.stop()
