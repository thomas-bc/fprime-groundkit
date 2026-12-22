#!/usr/bin/env bash
# F Prime at the revision the checks are made against (scripts/fprime.rev), with its tools.
#
# Usage: fprime.sh [directory]     (default: target/fprime of this repository; a relative one is from where
#                                   the script is called)
# scripts/fprime.rev names a branch of nasa/fprime (devel) or a commit. Clones what it names now, with its
# submodules, and installs requirements.txt (fprime-util, and fprime-gds for the comparison) in
# <directory>/fprime-venv. Does nothing when the directory already holds that commit, its submodules and the
# tools. A directory at another commit is a clone this script made before and is replaced; one that holds work
# (a change that is not committed, a commit on no remote, files that are not a checkout) is kept, and the
# script fails.
# FPRIME_REPOSITORY names another clone source (a fork, a local checkout).
set -euo pipefail
dir=${1:-}
case "$dir" in "" | /*) ;; *) dir=$PWD/$dir ;; esac
cd "$(dirname "$0")/.."
dir=${dir:-target/fprime}
repository=${FPRIME_REPOSITORY:-https://github.com/nasa/fprime}
rev=$(cat scripts/fprime.rev)
# The commit a branch is at; a commit is not a name the repository lists, and is taken as written.
commit=$(git ls-remote "$repository" "refs/heads/$rev" | cut -f1)
rev=${commit:-$rev}

kept() {
    echo "fprime.sh: $dir is not at $rev and $1: it is not replaced." >&2
    echo "  Put that work elsewhere (push it, or copy it) and remove the directory, or name another directory." >&2
    exit 1
}
if [ "$(git -C "$dir" rev-parse HEAD 2>/dev/null)" != "$rev" ]; then
    if [ -e "$dir/.git" ]; then
        [ -z "$(git -C "$dir" status --porcelain -- . ':!fprime-venv')" ] || kept "holds changes that are not committed"
        # A clone of this script has one commit, the one it fetched, and no branch.
        fetched=$(git -C "$dir" rev-parse --quiet --verify FETCH_HEAD || true)
        [ -z "$(git -C "$dir" rev-list --max-count=1 --all --not --remotes ${fetched:+"$fetched"})" ] || kept "holds commits that are on no remote"
    elif [ -n "$(ls -A "$dir" 2>/dev/null)" ]; then
        kept "is not a git checkout"
    fi
    rm -rf "$dir"
    git init --quiet "$dir"
    git -C "$dir" fetch --quiet --depth 1 "$repository" "$rev"
    git -C "$dir" checkout --quiet FETCH_HEAD
fi
# On every run: HEAD is at the commit before the submodules are fetched, and a fetch can fail there.
git -C "$dir" submodule update --quiet --init --depth 1
# Installed in full: pip writes fprime-util before the packages after it, so the file copied at the end says it.
if ! cmp -s "$dir/requirements.txt" "$dir/fprime-venv/requirements.txt"; then
    python3 -m venv --clear "$dir/fprime-venv"
    "$dir/fprime-venv/bin/pip" install --quiet -r "$dir/requirements.txt"
    cp "$dir/requirements.txt" "$dir/fprime-venv/requirements.txt"
fi
