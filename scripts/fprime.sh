#!/usr/bin/env bash
# F Prime at the revision the checks are made against (scripts/fprime.rev), with its tools.
#
# Usage: fprime.sh [directory]     (default: target/fprime)
# scripts/fprime.rev names a branch of nasa/fprime (devel) or a commit. Clones what it names now, with its
# submodules, and installs requirements.txt (fprime-util, and fprime-gds for the comparison) in
# <directory>/fprime-venv. Does nothing when the directory already holds that commit and its submodules.
# FPRIME_REPOSITORY names another clone source (a fork, a local checkout).
set -euo pipefail
cd "$(dirname "$0")/.."
dir=${1:-target/fprime}
repository=${FPRIME_REPOSITORY:-https://github.com/nasa/fprime}
rev=$(cat scripts/fprime.rev)
# The commit a branch is at; a commit is not a name the repository lists, and is taken as written.
commit=$(git ls-remote "$repository" "refs/heads/$rev" | cut -f1)
rev=${commit:-$rev}

if [ "$(git -C "$dir" rev-parse HEAD 2>/dev/null)" != "$rev" ]; then
    rm -rf "$dir"
    git init --quiet "$dir"
    git -C "$dir" fetch --quiet --depth 1 "$repository" "$rev"
    git -C "$dir" checkout --quiet FETCH_HEAD
fi
# On every run: HEAD is at the commit before the submodules are fetched, and a fetch can fail there.
git -C "$dir" submodule update --quiet --init --depth 1
if [ ! -x "$dir/fprime-venv/bin/fprime-util" ]; then
    python3 -m venv "$dir/fprime-venv"
    "$dir/fprime-venv/bin/pip" install --quiet -r "$dir/requirements.txt"
fi
