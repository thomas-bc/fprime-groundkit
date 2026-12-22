#!/usr/bin/env python3
"""The Rust of docs/plugins.md is code that compiles, and the files docs/requirements.md names exist;
`scripts/check.sh fast` runs this.

Every ```rust block of the guide is an excerpt of a source file of the workspace, which the checks compile
and test: its lines, without their indentation, are consecutive lines of one file. A line `// ...` in a
block stands for lines left out; the parts around it are in the same file, in that order. A block that is
not an excerpt is written again from the code (examples/custom-gds is there for that), never the reverse.
"""
import re
import sys
from pathlib import Path

GUIDE = Path("docs/plugins.md")


def lines(text):
    return [line.strip() for line in text.splitlines() if line.strip()]


def position(part, source, start):
    """Where `part` ends in `source` at or after `start`, or None."""
    for at in range(start, len(source) - len(part) + 1):
        if source[at : at + len(part)] == part:
            return at + len(part)
    return None


def holds(parts, source):
    at = 0
    for part in parts:
        at = position(part, source, at)
        if at is None:
            return False
    return True


sources = {path: lines(path.read_text()) for top in ("crates", "plugins", "examples") for path in Path(top).rglob("*.rs")}
guide = GUIDE.read_text()
broken = []
for block in re.finditer(r"^```rust\n(.*?)^```", guide, re.M | re.S):
    line = guide.count("\n", 0, block.start()) + 1
    parts = [lines(part) for part in re.split(r"^\s*// \.\.\.\s*$", block.group(1), flags=re.M)]
    parts = [part for part in parts if part]
    if not any(holds(parts, source) for source in sources.values()):
        # The first line that is in no file at all is the likeliest mistake.
        known = {text for source in sources.values() for text in source}
        unknown = next((text for part in parts for text in part if text not in known), None)
        broken.append(f"{GUIDE}:{line}: not an excerpt of a source file" + (f"; no file has `{unknown}`" if unknown else ""))
# The files the status column of the requirements names are files of the tree.
for row, text in enumerate(Path("docs/requirements.md").read_text().splitlines(), 1):
    for name in re.findall(r"`([\w.-]+/[\w./-]*\.\w+)`", text):
        if not Path(name).exists():
            broken.append(f"docs/requirements.md:{row}: no file {name}")
print("\n".join(broken))
sys.exit(1 if broken else 0)
