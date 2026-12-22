#!/usr/bin/env bash
# The checks of this repository, the same locally and in the workflow, in three levels:
#
#   fast     manifests, format, lints, `cargo deny`, the licence notices, `cargo test`, and the checks under tests/ that need the binaries only
#            (the page in Chromium on a GDS without a link among them)
#   ref      the checks under tests/ against the `Ref` deployment of F Prime, the browser checks included
#   compare  the bytes sent to the flight software and the data decoded, compared with the Python GDS
#            (tests/compare/README.md); not run on every push
#
# Usage: scripts/check.sh [fast] [ref] [compare]        (no level: all three)
#        scripts/check.sh setup                         (builds what `fast` and `ref` need; runs no check)
#
# `ref` and `compare` need F Prime: the branch scripts/fprime.rev names (devel of nasa/fprime), as it is now.
# Without FPRIME it is fetched into target/fprime with its tools (scripts/fprime.sh), and fetched again when
# the branch has moved (the script stops there when target/fprime holds work); FPRIME names another checkout
# that has its virtual environment in fprime-venv. Ref is built from copies of the checkout, once per revision,
# and at every run of a checkout with changes that are not committed: as
# it is (CCSDS framing, under target/ref-ccsds), with F Prime framing (under target/ref), and with
# CfdpManager in place of FileUplink and FileDownlink (under target/ref-cfdp).
#
# Every Cargo command takes --locked: Cargo.lock is used as committed, never resolved again here.
#
# One check alone, after a first run: target/test-venv/bin/pytest -c tests/pytest.ini tests/link
set -euo pipefail
cd "$(dirname "$0")/.."
levels=${*:-fast ref compare}
for level in $levels; do
    case "$level" in fast | ref | compare | setup) ;; *) echo "usage: scripts/check.sh [fast] [ref] [compare] | setup"; exit 2 ;; esac
done
out=target/check
# One run in a tree at a time: a second would remove the output and the temporary directory of the first.
mkdir -p target
exec 9> target/check.lock
flock --nonblock 9 || {
    echo "check.sh: another scripts/check.sh runs in this tree, or a process one started is still running (target/check.lock is held)" >&2
    exit 1
}
rm -rf "$out"
mkdir -p "$out/tmp"
# What a check writes outside its own directory is written here, not in the temporary directory of the machine.
export TMPDIR=$PWD/$out/tmp
tools=target/test-venv
fprime_gk=$PWD/target/debug/fprime-gk

# What the checks under tests/ run with, installed once: the packages of tests/requirements.txt and no other
# (each has its hash there; tests/requirements.in says how the file is made).
test_tools() {
    if ! cmp -s tests/requirements.txt "$tools/requirements.txt"; then
        python3 -m venv --clear "$tools"
        "$tools/bin/pip" install --quiet --require-hashes -r tests/requirements.txt
        cp tests/requirements.txt "$tools/requirements.txt"
    fi
}

# The Chromium the checks of the page run in, fetched once; what the fetch says is shown when it fails.
chromium() {
    "$tools/bin/playwright" install chromium > "$out/chromium.log" 2>&1 || { cat "$out/chromium.log"; exit 1; }
}

# The checks of one level, in parallel: each has its own ports and its own directory under target/check.
run_tests() {
    "$tools/bin/python" -m pytest -c tests/pytest.ini -q -n "${CHECK_JOBS:-auto}" -m "$1" tests
}

# F Prime, and Ref built from it with each framing, once in a run: `ref` is empty until then, whatever the
# environment of the caller holds under that name.
ref= ref_fprime= venv=
flight_software() {
    [ -n "${ref:-}" ] && return
    if [ -z "${FPRIME:-}" ]; then
        scripts/fprime.sh target/fprime
        FPRIME=$PWD/target/fprime
    fi
    # As full paths: Ref is built from another directory, where a relative entry of PATH names nothing.
    FPRIME=$(cd "$FPRIME" && pwd)
    export FPRIME
    venv=${FPRIME_VENV:-$FPRIME/fprime-venv}
    case "$venv" in /*) ;; *) venv=$PWD/$venv ;; esac
    revision=$(git -C "$FPRIME" rev-parse HEAD)
    echo "== Ref of F Prime $revision, as it is (CCSDS framing), with F Prime framing, and with CFDP"
    PATH="$venv/bin:$PATH" scripts/build-ref.sh "$FPRIME" target/ref-ccsds ccsds
    PATH="$venv/bin:$PATH" scripts/build-ref.sh "$FPRIME" target/ref fprime
    PATH="$venv/bin:$PATH" scripts/build-ref.sh "$FPRIME" target/ref-cfdp cfdp
    ref=$PWD/target/ref-ccsds/TestDeploymentsProject/build-artifacts/Linux/Ref
    ref_fprime=$PWD/target/ref/TestDeploymentsProject/build-artifacts/Linux/Ref
}

# What `fast` and `ref` build before they check anything, and no check: for a machine prepared ahead of the
# work (.github/workflows/copilot-setup-steps.yml), so that the first `fast` or `ref` starts on built trees.
setup() {
    cargo build --locked --workspace --quiet
    cargo test --locked --workspace --no-run --quiet
    "$tools/bin/playwright" install chromium >/dev/null
    flight_software
}

fast() {
    python3 scripts/check-manifests.py
    echo "  ok: manifests (unsafe forbidden, nothing publishable, dependencies of the workspace only, no plugin on a plugin but in its tests)"
    sha256sum --quiet -c THIRD_PARTY.sha256
    echo "  ok: the vendored JavaScript is the files of THIRD_PARTY.md"
    cargo fmt --check
    echo "  ok: cargo fmt --check"
    cargo clippy --locked --workspace --all-targets --quiet -- -D warnings
    echo "  ok: cargo clippy -D warnings"
    # MNT-5: no known vulnerability, no licence outside deny.toml, no crate from outside crates.io.
    cargo deny --version >/dev/null 2>&1 || { echo "cargo deny is not installed: see Checks in CONTRIBUTING.md"; exit 1; }
    cargo deny --log-level error check
    echo "  ok: cargo deny check"
    cargo about --version >/dev/null 2>&1 || { echo "cargo about is not installed: see Checks in CONTRIBUTING.md"; exit 1; }
    cargo about generate --locked about.hbs -o "$out/THIRD_PARTY_RUST.txt"
    cmp -s THIRD_PARTY_RUST.txt "$out/THIRD_PARTY_RUST.txt" \
        || { echo "THIRD_PARTY_RUST.txt is not the licences of the crates of Cargo.lock: a crate was added or removed, or"
             echo "its licence changed. Read the difference, then: cp $out/THIRD_PARTY_RUST.txt THIRD_PARTY_RUST.txt"
             diff THIRD_PARTY_RUST.txt "$out/THIRD_PARTY_RUST.txt" | head -40; exit 1; }
    echo "  ok: THIRD_PARTY_RUST.txt is the licence texts of the crates of Cargo.lock"
    cargo test --locked --workspace --quiet 2>&1 | tee "$out/test.log" | grep -E "^test result|FAILED|panicked|^error" \
        | awk '/^test result: ok/ {n += $4; next} {print; bad = 1} END {if (bad) exit 1; print "  ok: cargo test, " n " tests passed"}' \
        || { cat "$out/test.log"; exit 1; }
    cargo test --locked -p groundkit-data-products --test robustness --quiet
    echo "  ok: data-products robustness test"
    cargo build --locked --workspace --quiet
    chromium
    FPRIME_GK=$fprime_gk PYTHONPATH=python "$tools/bin/python" -m pytest -q -p no:cacheprovider --rootdir python python/tests/unit
    python3 examples/custom-gds/check.py target/debug tests/data/dictionary.json "$PWD/$out/example"
    run_tests fast
    python3 scripts/check-docs.py
    echo "  ok: the Rust and JavaScript of docs/plugins.md are excerpts of code that is built or served; the files docs/requirements.md names exist"
}

ref() {
    flight_software
    cargo build --locked --workspace --quiet
    chromium
    run_tests ref
}

compare() {
    flight_software
    cargo build --locked --workspace --quiet
    dictionary=$ref/dict/RefTopologyDictionary.json
    # The Python GDS is imported from the virtual environment of F Prime.
    python=$venv/bin/python
    PATH="$venv/bin:$PATH" "$python" tests/compare/compare.py --fprime-gk "$fprime_gk" --ref "$ref/bin/Ref" --framing ccsds \
        --dictionary "$dictionary" --python "$python" --out "$PWD/$out/compare"
    PATH="$venv/bin:$PATH" "$python" tests/compare/compare.py --fprime-gk "$fprime_gk" --ref "$ref_fprime/bin/Ref" --framing fprime \
        --dictionary "$ref_fprime/dict/RefTopologyDictionary.json" --python "$python" --out "$PWD/$out/compare-fprime"
    # The same scenario on bytes made here: what Ref does not send.
    PATH="$venv/bin:$PATH" "$python" tests/compare/compare.py --fprime-gk "$fprime_gk" --dictionary "$dictionary" \
        --python "$python" --out "$PWD/$out/synthetic"
    PATH="$venv/bin:$PATH" "$python" tests/compare/files.py --fprime-gk "$fprime_gk" --ref "$ref/bin/Ref" \
        --dictionary "$dictionary" --out "$PWD/$out/compare-files"
    FPRIME_GK=$fprime_gk DICTIONARY=$dictionary VENV=$venv OUT=$PWD/$out/seq bash tests/seq/run.sh
}

test_tools
for level in $levels; do
    echo "== $level"
    began=$SECONDS
    "$level"
    echo "== $level: passed in $((SECONDS - began)) s"
done

echo "== nothing left behind"
# Databases and logs go to the output directory of each check, never into the tree.
left=$(git status --porcelain --ignored=matching | grep -v -e '^!! target/$' -e '__pycache__/$' || true)
if [ -n "$left" ]; then
    echo "files left in the repository tree:"; echo "$left"; exit 1
fi
echo "  ok: no file left in the repository tree"
# A process started by a check and still running would disturb the next run: one whose command line names
# a file under target/ of this checkout, or the virtual environment of F Prime (the Python GDS).
running=$(ps -eww -o pid=,args=)
left=$(grep -F -e "$PWD/target/" ${venv:+-e "$venv/"} <<< "$running" | grep -v -e "scripts/check.sh" || true)
if [ -n "$left" ]; then
    echo "processes left running:"; echo "$left"; exit 1
fi
echo "  ok: no process left running"

echo "check: all passed ($levels)"
