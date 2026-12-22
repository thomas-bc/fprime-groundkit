"""`scripts/check-manifests.py` on a small workspace: a plugin may name another plugin in its tests only (MNT-1)."""
import subprocess
import sys
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[2] / "scripts" / "check-manifests.py"

WORKSPACE = """\
[workspace]
members = ["crates/*", "plugins/*"]
[workspace.package]
publish = false
[workspace.lints.rust]
unsafe_code = "forbid"
[workspace.dependencies]
groundkit-core = { path = "crates/groundkit-core" }
groundkit-one = { path = "plugins/one" }
groundkit-two = { path = "plugins/two" }
"""

CRATE = """\
[package]
name = "{name}"
publish.workspace = true
[lints]
workspace = true
"""


def check(out, sections):
    """What the script says of a workspace whose plugin `one` has `sections` (Cargo.toml text) after its package."""
    out = Path(out)
    for directory, name in (("crates/groundkit-core", "groundkit-core"), ("plugins/one", "groundkit-one"), ("plugins/two", "groundkit-two")):
        (out / directory / "src").mkdir(parents=True, exist_ok=True)
        (out / directory / "Cargo.toml").write_text(CRATE.format(name=name))
        (out / directory / "src" / "lib.rs").write_text("")
    (out / "Cargo.toml").write_text(WORKSPACE)
    one = out / "plugins" / "one"
    (one / "Cargo.toml").write_text(CRATE.format(name="groundkit-one") + sections)
    (one / "src" / "lib.rs").write_text("use groundkit_core as _;\n")
    (one / "tests").mkdir(exist_ok=True)
    (one / "tests" / "with_two.rs").write_text("use groundkit_two as _;\n")
    (one / "build.rs").write_text("use groundkit_two as _;\n")
    done = subprocess.run([sys.executable, SCRIPT], cwd=out, capture_output=True, text=True, timeout=60)
    return done.returncode, done.stdout + done.stderr


CORE = "[dependencies]\ngroundkit-core.workspace = true\n"
TWO = "groundkit-two.workspace = true\n"


def test_a_plugin_may_use_another_plugin_in_its_tests(out):
    assert check(out, CORE + "[dev-dependencies]\n" + TWO) == (0, "")


def test_a_plugin_that_is_built_from_another_plugin_is_refused(out):
    for section in ("dependencies", "build-dependencies"):
        sections = CORE + TWO if section == "dependencies" else CORE + f"[{section}]\n" + TWO
        code, said = check(out, sections)
        # The source of `one` does not name the plugin: that line is the "never names it" rule, not this one.
        refusals = [line for line in said.splitlines() if "a plugin depends" in line]
        assert code == 1, said
        assert refusals == [f"plugins/one/Cargo.toml: a plugin depends on the plugin groundkit-two in [{section}] (only its tests may)"]
    # In both places at once: the entry of the tests does not excuse the other.
    code, said = check(out, CORE + TWO + "[dev-dependencies]\n" + TWO)
    assert code == 1 and "in [dependencies]" in said and "in [dev-dependencies]" not in said, said
