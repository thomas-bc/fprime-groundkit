"""`scripts/check-docs.py` refuses a block of docs/plugins.md that is not an excerpt of code the checks build or load.

A small workspace of its own under the output directory: one crate with a file it compiles and one that no
`mod` names, a page module, and a guide written for each case."""
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[2] / "scripts" / "check-docs.py"
BLOCK = "```{language}\n{text}```\n"
CASES = [
    ("rust", "pub fn compiled() -> u8 {\n    1\n}\n", ""),
    ("rust", "pub fn inner() -> u8 {\n    2\n}\n", ""),
    ("rust", "pub fn orphan() -> u8 {\n    missing()\n}\n", "docs/plugins.md:1: not an excerpt of a source file that is compiled"),
    ("rust", "pub fn nowhere() {}\n", "docs/plugins.md:1: not an excerpt"),
    ("js", "// ui/tab.js\nclass Tab extends HTMLElement {\n  // ...\n}\ncustomElements.define(\"a-tab\", Tab);\n", ""),
    ("js", "// ui/tab.js\ncustomElements.define(\"another-tab\", Tab);\n", "docs/plugins.md:1: not an excerpt"),
]


@pytest.fixture(scope="module")
def workspace(module_out):
    root = Path(module_out) / "workspace"
    files = {
        "Cargo.toml": '[workspace]\nmembers = ["crates/one"]\nresolver = "2"\n',
        "crates/one/Cargo.toml": '[package]\nname = "one"\nversion = "0.0.0"\nedition = "2021"\n',
        "crates/one/src/lib.rs": "mod part;\npub fn compiled() -> u8 {\n    1\n}\n",
        "crates/one/src/part.rs": "mod inner;\n",
        "crates/one/src/part/inner.rs": "pub fn inner() -> u8 {\n    2\n}\n",
        # No `mod orphan;`: nothing compiles it.
        "crates/one/src/orphan.rs": "pub fn orphan() -> u8 {\n    missing()\n}\n",
        "crates/one/ui/tab.js": "class Tab extends HTMLElement {\n  connectedCallback() {}\n}\ncustomElements.define(\"a-tab\", Tab);\n",
        "docs/requirements.md": "",
    }
    for name, text in files.items():
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        (root / name).write_text(text)
    (root / ".agents" / "skills").mkdir(parents=True, exist_ok=True)  # the script lists it
    return root


@pytest.mark.parametrize("language, text, refused", CASES)
def test_a_block_of_the_guide_is_an_excerpt_of_code_that_is_built_or_loaded(workspace, language, text, refused):
    (workspace / "docs" / "plugins.md").write_text(BLOCK.format(language=language, text=text))
    done = subprocess.run([sys.executable, str(SCRIPT)], cwd=workspace, capture_output=True, text=True, timeout=120)
    assert done.stdout.strip().startswith(refused) and bool(done.stdout.strip()) == bool(refused), done.stdout + done.stderr
    assert done.returncode == (1 if refused else 0), done.stdout + done.stderr
