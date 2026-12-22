"""`scripts/build-ref.sh`, `scripts/fprime.sh` and the parts of `scripts/check.sh` that prepare and end a run,
each on a small tree written by the test: no F Prime, no network."""
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
GIT = ["git", "-c", "user.name=check", "-c", "user.email=check@example.invalid", "-c", "protocol.file.allow=always"]
CHECK = (ROOT / "scripts/check.sh").read_text()


def git(directory, *arguments):
    subprocess.run([*GIT, "-C", str(directory), *arguments], check=True, capture_output=True, text=True)


def repository(directory, files):
    directory.mkdir(parents=True)
    git(directory, "init", "--quiet", "--initial-branch", "devel")
    for name, text in files.items():
        (directory / name).parent.mkdir(parents=True, exist_ok=True)
        (directory / name).write_text(text)
    git(directory, "add", "-A")
    git(directory, "commit", "--quiet", "-m", "first")


def part(pattern):
    """The lines of check.sh that `pattern` finds, to run alone."""
    return re.search(pattern, CHECK, re.M | re.S).group(0)


def bash(script, directory, **options):
    return subprocess.run(["bash", "-euo", "pipefail", "-c", script], cwd=directory, capture_output=True, text=True, timeout=120, **options)


def test_build_ref_fails_when_the_build_leaves_no_ref(out):
    out = Path(out)
    repository(out / "fprime", {"TestDeploymentsProject/Ref/Top/topology.fpp": ""})
    tools = out / "bin"
    tools.mkdir()
    (tools / "fprime-util").write_text("#!/bin/sh\nexit 0\n")  # a build that makes nothing and says it went well
    (tools / "fprime-util").chmod(0o755)
    done = subprocess.run([ROOT / "scripts/build-ref.sh", out / "fprime", out / "work", "ccsds"], capture_output=True, text=True,
                          env={**os.environ, "PATH": f"{tools}:{os.environ['PATH']}"}, timeout=120)
    assert done.returncode != 0, "build-ref.sh exited 0 and there is no bin/Ref"
    assert "TestDeploymentsProject/build-artifacts/Linux/Ref/bin/Ref" in done.stderr
    # Nothing says "built from this revision": the next run builds again.
    assert not (out / "work/ref-build.rev").exists()


def test_fprime_sh_fetches_again_the_submodules_a_run_before_did_not_get(out):
    out = Path(out)
    repository(out / "lib", {"file": ""})
    repository(out / "fprime", {"requirements.txt": ""})
    git(out / "fprime", "submodule", "add", "--quiet", str(out / "lib"), "lib")
    # The address answers nothing, as when the network fails after the checkout.
    git(out / "fprime", "config", "-f", ".gitmodules", "submodule.lib.url", str(out / "nowhere"))
    git(out / "fprime", "commit", "--quiet", "-am", "a submodule that cannot be fetched")
    env = {**os.environ, "FPRIME_REPOSITORY": str(out / "fprime"), "GIT_CONFIG_COUNT": "1",
           "GIT_CONFIG_KEY_0": "protocol.file.allow", "GIT_CONFIG_VALUE_0": "always"}

    def run():
        return subprocess.run([ROOT / "scripts/fprime.sh", out / "checkout"], capture_output=True, text=True, env=env, timeout=300)

    assert run().returncode != 0, "the submodule was fetched: the test is wrong"
    # The address answers now: the second run gets what the first did not.
    (out / "lib").rename(out / "nowhere")
    second = run()
    assert second.returncode == 0, second.stdout + second.stderr
    assert (out / "checkout/lib/file").exists(), "the second run exited 0 and lib/ is empty"


def test_the_end_of_check_sh_names_the_processes_of_this_checkout_only(out):
    end = part(r"^# A process started by a check.*?no process left running\"\n")
    # A checkout whose path is not a regular expression for itself.
    checkout = Path(out) / "c++ (1)"
    (checkout / "target").mkdir(parents=True)
    (checkout / "target/log").write_text("")
    left = subprocess.Popen(["tail", "-f", checkout / "target/log"], stdout=subprocess.DEVNULL)
    # Not of the checks: it only names the Python GDS.
    reader = subprocess.Popen(["tail", "-f", "docs/migrating-from-fprime-gds.md"], cwd=ROOT, stdout=subprocess.DEVNULL)
    try:
        done = bash("venv=\n" + end, checkout)
    finally:
        for process in (left, reader):
            process.kill()
            process.wait()
    named = [int(line.split()[0]) for line in done.stdout.splitlines() if line.split()[:1] and line.split()[0].isdigit()]
    assert left.pid in named, f"a process of target/ left running is not named:\n{done.stdout}"
    assert reader.pid not in named, f"a process that is not of the checks is named:\n{done.stdout}"
    assert done.returncode == 1 and "processes left running:" in done.stdout


def test_check_sh_builds_ref_whatever_the_environment_holds(out):
    # The function with the line before it, which says that nothing is built yet.
    function = part(r"^(?:\w+=(?: \w+=)*\n)?flight_software\(\) \{\n.*?^\}\n")
    fake = Path(out) / "scripts"
    fake.mkdir(parents=True)
    for name in ("fprime.sh", "build-ref.sh"):
        (fake / name).write_text("#!/bin/sh\nexit 0\n")
        (fake / name).chmod(0o755)
    repository(Path(out) / "target/fprime", {"file": ""})
    env = {key: value for key, value in os.environ.items() if key not in ("FPRIME", "FPRIME_VENV")}
    probe = function + 'flight_software\necho "FPRIME=${FPRIME:-unset} venv=${venv:-unset}"\n'
    said = [bash(probe, out, env=env | extra).stdout for extra in ({}, {"ref": "refs/heads/main"})]
    here = Path(out).resolve() / "target/fprime"
    assert f"FPRIME={here} venv={here}/fprime-venv" in said[0], "the test is wrong: " + said[0]
    assert said[1] == said[0], "with `ref` in the environment, F Prime is neither fetched nor built"


def test_the_test_tools_are_the_packages_of_requirements_txt_and_no_other(out):
    out = Path(out)
    function = part(r"^test_tools\(\) \{\n.*?^\}\n")
    (out / "tests").mkdir()
    (out / "tests/requirements.txt").write_text("")  # the file now: nothing
    tools = out / "target/test-venv"
    subprocess.run([sys.executable, "-m", "venv", tools], check=True)
    site = next(tools.glob("lib/python*/site-packages"))
    (site / "package_of_the_file_before.py").write_text("")  # what the file before installed
    (tools / "requirements.txt").write_text("package-of-the-file-before==1\n")
    done = bash(f"tools=target/test-venv\n{function}test_tools", out)
    assert done.returncode == 0, done.stdout + done.stderr
    assert (tools / "requirements.txt").read_text() == "", "the test is wrong: test_tools did not install again"
    assert not (site / "package_of_the_file_before.py").exists(), "a package tests/requirements.txt no longer names is still installed"
