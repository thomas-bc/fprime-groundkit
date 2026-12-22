#!/usr/bin/env python3
"""The Rust and the JavaScript of docs/plugins.md are code of the tree, the files docs/requirements.md names
exist, and the agent skills are what they say; `scripts/check.sh fast` runs this.

Every ```rust block of the guide is an excerpt of a source file a target of the workspace is built from (its
root, or a file a `mod` line reaches from it), which the checks compile and test: its lines, without their
indentation, are consecutive lines of one file. A line `// ...` in a block stands for lines left out; the
parts around it are in the same file, in that order. Every ```js block is an excerpt, in the same way, of
the `.js` file its first line names (`// ui/notes.js`). A block that is not an excerpt is written again from
the code (examples/custom-gds is there for that), never the reverse.

Not checked: that the parts around a `// ...` compile once put together, and the blocks of other languages.

The skills of .agents/skills are of two kinds. `fprime-groundkit` is for a user, who has the binary and not
this repository: the binary embeds it, so it links no file of this repository. Every other skill is for work
on this repository: its name starts with `gk-dev-`, nothing embeds it, and the files it names exist.
"""
import json
import re
import subprocess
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


def compiled():
    """The files the targets of the workspace are built from: each root and what its `mod` lines reach."""
    metadata = subprocess.run(["cargo", "metadata", "--format-version", "1", "--no-deps", "--offline"],
                              check=True, capture_output=True, text=True).stdout
    roots = [Path(target["src_path"]) for package in json.loads(metadata)["packages"] for target in package["targets"]]
    found, left = set(), [(root, root.parent) for root in roots]
    while left:
        path, directory = left.pop()
        if path in found or not path.is_file():
            continue
        found.add(path)
        for name in re.findall(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;", path.read_text(), re.M):
            # `mod name;` is name.rs or name/mod.rs; the modules of name.rs are under name/.
            left += [(directory / f"{name}.rs", directory / name), (directory / name / "mod.rs", directory / name)]
    return found


def files(suffix):
    return {path: lines(path.read_text()) for top in ("crates", "plugins", "examples") for path in Path(top).rglob(f"*.{suffix}")}


built = compiled()
rust = files("rs")
sources = {
    "rust": {path: text for path, text in rust.items() if path.resolve() in built},
    "js": files("js"),
}
guide = GUIDE.read_text()
broken = []
for block in re.finditer(r"^```(rust|js)\n(.*?)^```", guide, re.M | re.S):
    line = guide.count("\n", 0, block.start()) + 1
    language, text = block.group(1), block.group(2)
    among = sources[language]
    named = re.match(r"// (\S+\.js)\b.*\n", text) if language == "js" else None
    if named:
        text = text[named.end() :]
        among = {path: source for path, source in among.items() if path.as_posix().endswith("/" + named.group(1))}
    parts = [lines(part) for part in re.split(r"^\s*// \.\.\.\s*$", text, flags=re.M)]
    parts = [part for part in parts if part]
    if not any(holds(parts, source) for source in among.values()):
        left_out = [path for path, source in rust.items() if language == "rust" and holds(parts, source)]
        if left_out:
            broken.append(f"{GUIDE}:{line}: not an excerpt of a source file that is compiled: no target is built from {left_out[0]}")
            continue
        # The first line that is in no file at all is the likeliest mistake.
        known = {text for source in among.values() for text in source}
        unknown = next((text for part in parts for text in part if text not in known), None)
        broken.append(f"{GUIDE}:{line}: not an excerpt of a source file" + (f"; no file has `{unknown}`" if unknown else ""))
# The files the status column of the requirements names are files of the tree.
for row, text in enumerate(Path("docs/requirements.md").read_text().splitlines(), 1):
    for name in re.findall(r"`([\w.-]+/[\w./-]*\.\w+)`", text):
        if not Path(name).exists():
            broken.append(f"docs/requirements.md:{row}: no file {name}")

SKILLS, USER, DEV = Path(".agents/skills"), "fprime-groundkit", "gk-dev-"
# What a skill names: the target of a Markdown link, and a path of this tree in backticks.
LINK = re.compile(r"\]\(([^)#\s]+)(?:#[^)]*)?\)")
QUOTED = re.compile(r"`((?:\.agents|\.github|crates|docs|examples|fixtures|plugins|python|scripts|tests)/[\w./-]*|[A-Z_]+\.md)[`\s]")
for skill in sorted(path for path in SKILLS.iterdir() if path.is_dir()):
    file = skill / "SKILL.md"
    text = file.read_text() if file.exists() else ""
    if not re.match(rf"---\nname: {re.escape(skill.name)}\ndescription: \S[^\n]*\n---\n", text):
        broken.append(f"{file}: does not start with the front matter `name: {skill.name}`, then `description:`")
    def named(*patterns):
        found = [(text.count("\n", 0, m.start()) + 1, m.group(1)) for pattern in patterns for m in pattern.finditer(text)]
        return [(line, name) for line, name in found if "://" not in name and not name.startswith("mailto:")]

    if skill.name == USER:
        broken += [f"{file}:{line}: links {name}, a file of this repository, which a user of the binary does not have"
                   for line, name in named(LINK)]
    elif not skill.name.startswith(DEV):
        broken.append(f"{skill}: a skill for work on this repository is named {DEV}<what it does>")
    else:
        broken += [f"{file}:{line}: no file {name}" for line, name in named(LINK, QUOTED)
                   if not ((skill / name).exists() or Path(name).exists())]
# Only the skill for users is compiled into a binary.
for path, source in ((path, path.read_text()) for top in ("crates", "plugins", "examples") for path in Path(top).rglob("*.rs")):
    for row, text in enumerate(source.splitlines(), 1):
        for name in re.findall(r"skills/([\w-]+)", text) if "include" in text else []:
            if name != USER:
                broken.append(f"{path}:{row}: embeds the skill {name}; only {USER} is for users of the binary")
print("\n".join(broken))
sys.exit(1 if broken else 0)
