#!/usr/bin/env python3
"""The rules every Cargo.toml of the workspace keeps; `scripts/check.sh fast` runs this.

Usage: check-manifests.py      (from the root of the repository; prints each broken rule, exit 1)
"""
import os
import re
import sys
import tomllib
from pathlib import Path

root = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]
shared = root["dependencies"]
plugins = {tomllib.loads(path.read_text())["package"]["name"] for path in Path("plugins").glob("*/Cargo.toml")}
broken = []


def plugin_of(crate, name, entry):
    """The plugin an entry of a manifest is, whatever the name it is written under, or None: the line of
    [workspace.dependencies] it takes, or its own, says the package (`package =`) and where it is (`path =`)."""
    if isinstance(entry, dict) and entry.get("workspace") is True:
        entry, crate = shared.get(name), Path(".")
    if not isinstance(entry, dict):
        return name if name in plugins else None
    package = entry.get("package", name)
    if package in plugins:
        return package
    path = Path(os.path.normpath(crate / entry["path"])) if "path" in entry else None
    if path and path.parts[:1] == ("plugins",) and (path / "Cargo.toml").exists():
        return tomllib.loads((path / "Cargo.toml").read_text())["package"]["name"]
    return None


if root["lints"]["rust"].get("unsafe_code") != "forbid":
    broken.append("Cargo.toml: [workspace.lints.rust] does not forbid unsafe_code")
if root["package"].get("publish") is not False:
    broken.append("Cargo.toml: [workspace.package] does not say publish = false")

for path in sorted(Path(".").glob("*/*/Cargo.toml")):
    if path.parts[0] not in ("crates", "plugins", "examples"):
        continue
    crate = path.parent
    manifest = tomllib.loads(path.read_text())
    package = manifest["package"]
    if manifest.get("lints") != {"workspace": True}:
        broken.append(f"{path}: does not take the lints of the workspace (unsafe_code = forbid)")
    # Not on crates.io, and never under a name that is someone else's crate there.
    if package.get("publish") != {"workspace": True}:
        broken.append(f"{path}: does not say publish.workspace = true")
    if crate.parts[0] != "examples" and not package["name"].startswith("groundkit"):
        broken.append(f"{path}: the name of the package does not start with groundkit")

    tests = [crate / test["path"] for test in manifest.get("test", []) if "path" in test]
    sources = {
        "dependencies": list((crate / "src").rglob("*.rs")),
        "dev-dependencies": [*crate.rglob("*.rs"), *tests],
        "build-dependencies": [crate / "build.rs"],
    }
    for section, files in sources.items():
        code = "\n".join(file.read_text() for file in files if file.exists())
        for name, entry in manifest.get(section, {}).items():
            # MNT-5: a dependency is a line of the workspace Cargo.toml; a crate chooses only its features.
            if not (isinstance(entry, dict) and entry.get("workspace") is True and name in shared):
                broken.append(f"{path}: {name} is not taken from [workspace.dependencies] with workspace = true")
            # MNT-1: what a plugin is built from is the core crates only, never another plugin. Its tests may
            # use one (dev-dependencies): they are not in the binary, so any plugin can still be left out.
            plugin = plugin_of(crate, name, entry) if crate.parts[0] == "plugins" and section != "dev-dependencies" else None
            if plugin:
                written = "" if plugin == name else f", written {name},"
                broken.append(f"{path}: a plugin depends on the plugin {plugin}{written} in [{section}] (only its tests may)")
            if not re.search(rf"\b{name.replace('-', '_')}\b", code):
                broken.append(f"{path}: {name} is in [{section}] and the code never names it")
    if "target" in manifest:
        broken.append(f"{path}: dependencies under [target.*] are not checked by this script")

sys.exit("\n".join(broken) if broken else 0)
