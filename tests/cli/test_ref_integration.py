"""The `Ref` integration tests of F Prime (`TestDeploymentsProject/Ref/test/int`, unchanged) run against
`fprime-gk` through the `fprime_test_api` fixture of `fprime_groundkit`."""
import os
import re
import shutil
import subprocess
import sys
import warnings
from datetime import datetime
from pathlib import Path
from xml.etree import ElementTree

from lib.gds import flight

ROOT = Path(__file__).resolve().parents[2]
# Needs fprime-fpyc with llvmlite, which the environment of F Prime does not have: it fails before reaching any GDS.
DESELECTED = "test_fpy.py::test_fpy_sequence"
# What F Prime (scripts/fprime.rev) held besides when this was last changed: the cases that run, and those of test_rust.py,
# which skips itself without fprime-wasm. A change of either number is a change of F Prime or of the environment.
RUN, SKIPPED = 13, 14


def lost_by_ref(out, failed):
    """Events Ref printed during the failed tests and never wrote to the link: their times are not in the test log.

    Ref stamps events with the clock of the machine, so a test's lines in the log give its span of flight time.
    """
    with open(f"{out}/ref.log") as file:
        printed = {(int(s), int(u)) for s, u in re.findall(r"^EVENT: \(\d+\) \(2:(\d+),(\d+)\)", file.read(), re.M)}
    received, spans = set(), []
    for log in Path(f"{out}/logs").glob("test-*.log"):
        text = log.read_text()
        received |= {(int(s), int(u)) for s, u in re.findall(r"\(2\(0\)-(\d+):(\d+)\)", text)}
        starts = [(datetime.fromisoformat(stamp + "+00:00").timestamp(), name)
                  for stamp, name in re.findall(r"^(\S+) \[Test API\] \[STARTING CASE\] (\S+)", text, re.M)]
        ends = [start for start, _ in starts[1:]] + [float("inf")]
        spans += [(start, end) for (start, name), end in zip(starts, ends) if any(test.endswith(f"::{name}") for test in failed)]
    return sorted(t for t in printed - received if any(start <= t[0] + t[1] / 1e6 < end for start, end in spans))


def test_ref_integration_tests_of_fprime_pass(groundkit_bin, ref_bin, dictionary, fprime_venv, out, monkeypatch):
    source = Path(ref_bin).parents[5] / "TestDeploymentsProject" / "Ref" / "test" / "int"
    tests = f"{out}/int"
    shutil.copytree(source, tests)
    with flight(groundkit_bin, ref_bin, dictionary, out) as gds:
        def run_tests(names, *more):
            return subprocess.run(
                [sys.executable, "-m", "pytest", "-p", "no:cacheprovider", "-p", "fprime_groundkit.pytest_plugin", "--rootdir", ".",
                 "-v", "-rs", "--groundkit-url", gds.url, "--groundkit-logs", f"{out}/logs",
                 "--deployment-config", "int_config.json", "--dictionary", dictionary, *more, *names],
                cwd=tests,
            ).returncode

        # The environment of those tests is set here rather than handed over: a failure prints what it was handed.
        monkeypatch.setenv("PYTHONPATH", str(ROOT / "python"))
        monkeypatch.setenv("FPRIME_GK", groundkit_bin)
        # fprime-seqgen, which the tests call, is in the environment of F Prime.
        monkeypatch.setenv("PATH", f"{fprime_venv}/bin" + os.pathsep + os.environ["PATH"])

        report = f"{out}/results.xml"
        names = sorted(name for name in os.listdir(tests) if name.endswith(".py"))
        code = run_tests(names, "--deselect", DESELECTED, "--junitxml", report)
        cases = list(ElementTree.parse(report).iter("testcase"))
        failed = [f"{case.get('classname').replace('.', '/')}.py::{case.get('name')}"
                  for case in cases if case.find("failure") is not None or case.find("error") is not None]
        # Ref drops events of a burst now and then (with the Python GDS too). A test that failed is run once
        # more, alone, only when Ref printed events that it never wrote to the link; any other failure stands.
        if code and failed and (lost := lost_by_ref(out, failed)):
            # A warning, so that the summary of a run that passed names what passed only the second time.
            warnings.warn(f"Ref printed {len(lost)} event(s) that it did not send (first at {lost[0][0]}:{lost[0][1]}); "
                          f"run a second time: {', '.join(failed)}")
            code = run_tests(failed)
        assert code == 0, f"failed: {failed} (the output of the tests is above)"
        skipped = [case for case in cases if case.find("skipped") is not None]
        assert {case.get("classname") for case in skipped} <= {"test_rust"}, "a case outside test_rust.py was skipped"
        assert (len(cases) - len(skipped), len(skipped)) == (RUN, SKIPPED), "not the cases this check expects (run, skipped)"
