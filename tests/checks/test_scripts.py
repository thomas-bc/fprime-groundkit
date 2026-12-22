"""`scripts/build-ref.sh`, `scripts/fprime.sh` and the parts of `scripts/check.sh` that prepare and end a run,
each on a small tree written by the test: no F Prime, no network."""
import os
import re
import signal
import subprocess
import sys
import zipfile
from pathlib import Path

from lib.process import wait_for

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


FILE = {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "protocol.file.allow", "GIT_CONFIG_VALUE_0": "always"}
TOP = "TestDeploymentsProject/Ref/Top"
FPRIME = {f"{TOP}/topology.fpp": "import ComCcsds.Subtopology\n", f"{TOP}/RefTopologyDefs.hpp": "", f"{TOP}/RefPackets.fppi": ""}
BUILT = "TestDeploymentsProject/build-artifacts/Linux/Ref/bin/Ref"


def fprime_sh(directory, upstream, cwd=None, **extra):
    return subprocess.run([ROOT / "scripts/fprime.sh", directory], cwd=cwd, capture_output=True, text=True,
                          env={**os.environ, **FILE, "FPRIME_REPOSITORY": str(upstream), **extra}, timeout=300)


def test_fprime_sh_keeps_a_checkout_that_holds_work(out):
    out = Path(out)
    repository(out / "upstream", {"requirements.txt": "", "file": "first\n"})
    # A clone the script made, then the branch moves: that one holds nothing of its own and is replaced.
    assert fprime_sh(out / "clone", out / "upstream").returncode == 0
    (out / "upstream/file").write_text("second\n")
    git(out / "upstream", "commit", "--quiet", "-am", "second")
    done = fprime_sh(out / "clone", out / "upstream")
    assert done.returncode == 0 and (out / "clone/file").read_text() == "second\n", done.stderr

    # The same clone with a file that is not committed, and the branch moves again.
    (out / "clone/tried.cpp").write_text("an edit to try against Ref\n")
    (out / "upstream/file").write_text("third\n")
    git(out / "upstream", "commit", "--quiet", "-am", "third")
    done = fprime_sh(out / "clone", out / "upstream")
    assert (out / "clone/tried.cpp").exists(), "fprime.sh removed a checkout with a file that is not committed"
    assert done.returncode != 0 and str(out / "clone") in done.stderr and "not committed" in done.stderr, done.stderr

    # A checkout of someone, clean, whose commits are on no remote.
    repository(out / "mine", {"requirements.txt": "", "file": "mine\n"})
    done = fprime_sh(out / "mine", out / "upstream")
    assert (out / "mine/file").read_text() == "mine\n", "fprime.sh removed a checkout whose commits are on no remote"
    assert done.returncode != 0 and "on no remote" in done.stderr, done.stderr

    # A directory that is not a checkout at all.
    (out / "files").mkdir()
    (out / "files/notes.txt").write_text("")
    done = fprime_sh(out / "files", out / "upstream")
    assert (out / "files/notes.txt").exists() and done.returncode != 0, done.stderr


def test_fprime_sh_takes_its_directory_from_where_it_is_called(out):
    out = Path(out)
    repository(out / "upstream", {"requirements.txt": ""})
    (out / "elsewhere").mkdir()
    name = f"fprime-{os.getpid()}"  # not a name of this repository, were the clone to go there
    try:
        done = fprime_sh(name, out / "upstream", cwd=out / "elsewhere")
        in_tree = (ROOT / name).exists()
    finally:
        subprocess.run(["rm", "-rf", ROOT / name], check=True)
    assert done.returncode == 0, done.stderr
    assert (out / "elsewhere" / name / "requirements.txt").exists() and not in_tree, \
        f"the clone went to {ROOT / name}, not to the directory named where the script was called"


def test_fprime_sh_installs_again_the_tools_a_run_before_did_not_finish(out):
    out = Path(out)
    repository(out / "upstream", {"requirements.txt": "package-that-does-not-exist-anywhere==1\n"})
    assert fprime_sh(out / "checkout", out / "upstream", PIP_NO_INDEX="1").returncode != 0, "the test is wrong: the install went well"
    # What an install that stops half way leaves: the first package and its script, not the others.
    tool = out / "checkout/fprime-venv/bin/fprime-util"
    tool.write_text("#!/bin/sh\n")
    tool.chmod(0o755)
    done = fprime_sh(out / "checkout", out / "upstream", PIP_NO_INDEX="1")
    assert done.returncode != 0, "fprime.sh exited 0 on an environment that lacks packages of requirements.txt"


def wheel(directory, name, files, requires=(), script=None):
    """A wheel written by hand: no build tool, no network."""
    info = f"{name}-1.dist-info"
    with zipfile.ZipFile(directory / f"{name}-1-py3-none-any.whl", "w") as archive:
        for path, text in files.items():
            archive.writestr(path, text)
        archive.writestr(f"{info}/METADATA", f"Metadata-Version: 2.1\nName: {name}\nVersion: 1\n" + "".join(f"Requires-Dist: {r}\n" for r in requires))
        archive.writestr(f"{info}/WHEEL", "Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: py3-none-any\n")
        if script:
            archive.writestr(f"{info}/entry_points.txt", f"[console_scripts]\n{script} = {name}:main\n")
        archive.writestr(f"{info}/RECORD", "")


def test_fprime_sh_installs_again_after_a_pip_that_was_interrupted(out):
    """requirements.txt names a large package that needs a small one with the script `fprime-util` (as fprime-gds
    needs fprime-tools); the run is interrupted once pip has written the script and still unpacks the large one."""
    out = Path(out)
    (out / "wheels").mkdir(parents=True)
    wheel(out / "wheels", "tools", {"tools/__init__.py": "def main():\n    pass\n"}, script="fprime-util")
    wheel(out / "wheels", "large", {f"large/m{n}.py": "x = 1\n" * 200 for n in range(30000)}, requires=["tools"])
    repository(out / "upstream", {"requirements.txt": "large\n"})
    env = {**os.environ, **FILE, "FPRIME_REPOSITORY": str(out / "upstream"), "PIP_NO_INDEX": "1", "PIP_FIND_LINKS": str(out / "wheels")}
    command = [ROOT / "scripts/fprime.sh", out / "checkout"]
    tool = out / "checkout/fprime-venv/bin/fprime-util"
    first = subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    try:
        wait_for("pip to write fprime-util", lambda: tool.exists() or first.poll() is not None, 240)
        assert first.poll() is None, "the test is wrong: the install ended before it could be interrupted"
        os.killpg(first.pid, signal.SIGTERM)
        assert first.wait(timeout=60) != 0, "the test is wrong: the interrupted run exited 0"
    finally:
        if first.poll() is None:
            os.killpg(first.pid, signal.SIGKILL)
    python = out / "checkout/fprime-venv/bin/python"

    def large():
        return subprocess.run([python, "-c", "import large.m29999"], capture_output=True).returncode == 0

    assert tool.exists() and not large(), "the test is wrong: the large package was installed whole before the interrupt"
    second = subprocess.run(command, env=env, capture_output=True, text=True, timeout=300)
    assert second.returncode == 0 and large(), f"exit {second.returncode}, the large package is {'' if large() else 'not '}installed: {second.stderr.strip()}"


def test_fprime_sh_uses_the_checkout_it_made_when_the_source_cannot_be_read(out):
    out = Path(out)
    repository(out / "upstream", {"requirements.txt": ""})
    first = fprime_sh(out / "checkout", out / "upstream")
    assert first.returncode == 0, "the test is wrong: " + first.stderr
    # No network: the source cannot be reached any more.
    (out / "upstream").rename(out / "gone")
    second = fprime_sh(out / "checkout", out / "upstream")
    assert second.returncode == 0 and "fprime.sh: cannot read" in second.stderr and "uses the checkout" in second.stderr, \
        f"exit {second.returncode}: {second.stderr.strip()!r}"
    # Without a complete checkout there is nothing to go on with: the script says what to do.
    third = fprime_sh(out / "other", out / "upstream")
    assert third.returncode == 1 and "fprime.sh: cannot read" in third.stderr and "FPRIME=" in third.stderr, \
        f"exit {third.returncode}: {third.stderr.strip()!r}"
    assert not (out / "other").exists()


def fprime_util(directory):
    """An `fprime-util` whose build writes bin/Ref, holding Top/topology.fpp as built, and the dictionary."""
    directory.mkdir(parents=True)
    made = "../build-artifacts/Linux/Ref"
    (directory / "fprime-util").write_text(
        f"#!/bin/sh\n[ \"$1\" = build ] || exit 0\nmkdir -p {made}/bin {made}/dict\n"
        f"cp Top/topology.fpp {made}/bin/Ref\nchmod +x {made}/bin/Ref\necho '{{}}' > {made}/dict/RefTopologyDictionary.json\n")
    (directory / "fprime-util").chmod(0o755)
    return {**os.environ, "PATH": f"{directory}:{os.environ['PATH']}"}


def build_ref(env, *arguments):
    done = subprocess.run([ROOT / "scripts/build-ref.sh", *arguments], capture_output=True, text=True, env=env, timeout=120)
    assert done.returncode == 0, done.stderr


def test_build_ref_builds_again_when_the_checkout_changed_without_a_commit(out):
    out = Path(out)
    repository(out / "fprime", FPRIME)
    env = fprime_util(out / "bin")
    built = out / "work" / BUILT
    build_ref(env, out / "fprime", out / "work", "ccsds")
    assert built.read_text() == FPRIME[f"{TOP}/topology.fpp"]
    # Nothing changed: the Ref built before is kept as it is.
    made = built.stat().st_mtime_ns
    build_ref(env, out / "fprime", out / "work", "ccsds")
    assert built.stat().st_mtime_ns == made, "Ref was built again from a checkout that did not change"
    # An edit, then another of the same file: each is built.
    for text in ("edited, not committed\n", "edited again\n"):
        (out / "fprime" / TOP / "topology.fpp").write_text(text)
        build_ref(env, out / "fprime", out / "work", "ccsds")
        assert built.read_text() == text, "build-ref.sh exited 0 and left the Ref of the checkout as it was before the edit"
    # The edits taken back: the Ref of the commit, not the one of the last edit.
    git(out / "fprime", "checkout", "--quiet", "--", ".")
    build_ref(env, out / "fprime", out / "work", "ccsds")
    assert built.read_text() == FPRIME[f"{TOP}/topology.fpp"], "the Ref of an edit is kept for the commit"


def test_build_ref_builds_again_for_another_variant(out):
    out = Path(out)
    repository(out / "fprime", FPRIME)
    env = fprime_util(out / "bin")
    build_ref(env, out / "fprime", out / "work", "ccsds")
    build_ref(env, out / "fprime", out / "work", "fprime")
    built = (out / "work" / BUILT).read_text()
    assert "ComFprime" in built, f"build-ref.sh ... fprime exited 0 and the Ref is the one built for ccsds: {built!r}"


def test_check_sh_builds_ref_with_the_tools_of_a_checkout_named_by_a_relative_path(out):
    out = Path(out)
    function = part(r"^(?:\w+=(?: \w+=)*\n)?flight_software\(\) \{\n.*?^\}\n")
    # The first build alone (ccsds): the two others change files this small tree does not have.
    for line in ('target/ref fprime', 'target/ref-cfdp cfdp'):
        function = function.replace(f'    PATH="$venv/bin:$PATH" scripts/build-ref.sh "$FPRIME" {line}\n', "")
    assert function.count("build-ref.sh") == 1, function
    (out / "gk/scripts").mkdir(parents=True)
    (out / "gk/scripts/build-ref.sh").symlink_to(ROOT / "scripts/build-ref.sh")
    repository(out / "fprime", FPRIME)
    fprime_util(out / "fprime/fprime-venv/bin")
    # No other fprime-util: the one of the checkout builds, or none does.
    path = os.pathsep.join(entry for entry in os.environ["PATH"].split(os.pathsep) if not (Path(entry) / "fprime-util").exists())
    env = {key: value for key, value in os.environ.items() if key != "FPRIME_VENV"} | {"FPRIME": "../fprime", "PATH": path}
    done = bash(function + "flight_software\n", out / "gk", env=env)
    assert done.returncode == 0, f"exit {done.returncode}: {done.stderr.strip()}"
    assert (out / "gk/target/ref-ccsds" / BUILT).read_text() == FPRIME[f"{TOP}/topology.fpp"]


def test_a_second_check_sh_in_a_tree_is_refused_and_removes_nothing(out):
    out = Path(out)
    start = part(r"^out=target/check\n.*?^export TMPDIR=.*?\n")
    (out / "tree").mkdir()
    # The first run: started, then waiting for a line with its output written.
    script = start + 'echo output > "$out/fast.log"; echo started; read -r _; ls "$TMPDIR" "$out/fast.log"'
    first = subprocess.Popen(["bash", "-euo", "pipefail", "-c", script], cwd=out / "tree", text=True,
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        assert first.stdout.readline() == "started\n", first.stderr.read()
        second = bash(start, out / "tree")
        _, errors = first.communicate("go on\n", timeout=60)
    finally:
        if first.poll() is None:
            first.kill()
    assert first.returncode == 0, f"the first run lost its files to the second: {errors.strip()}"
    assert second.returncode == 1 and "another scripts/check.sh runs in this tree" in second.stderr, second
    # The first has ended: the next one starts.
    assert bash(start, out / "tree").returncode == 0
