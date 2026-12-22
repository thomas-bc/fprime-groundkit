#!/usr/bin/env bash
# F Prime at the revision the checks are made against (scripts/fprime.rev), with its tools.
#
# Usage: fprime.sh [directory]     (default: target/fprime)
# Clones the revision with its submodules and installs requirements.txt (fprime-util, and
# fprime-gds for the comparison) in <directory>/fprime-venv. Does nothing when the directory
# already holds that revision. The revision is one of nasa/fprime;
# FPRIME_REPOSITORY names another clone source (a fork, a local checkout).
set -euo pipefail
cd "$(dirname "$0")/.."
rev=$(cat scripts/fprime.rev)
dir=${1:-target/fprime}
repository=${FPRIME_REPOSITORY:-https://github.com/nasa/fprime}

if [ "$(git -C "$dir" rev-parse HEAD 2>/dev/null)" != "$rev" ]; then
    rm -rf "$dir"
    git init --quiet "$dir"
    git -C "$dir" fetch --quiet --depth 1 "$repository" "$rev"
    git -C "$dir" checkout --quiet FETCH_HEAD
    git -C "$dir" submodule update --quiet --init --depth 1
fi
if [ ! -x "$dir/fprime-venv/bin/fprime-util" ]; then
    python3 -m venv "$dir/fprime-venv"
    "$dir/fprime-venv/bin/pip" install --quiet -r "$dir/requirements.txt"
fi
