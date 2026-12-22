#!/usr/bin/env bash
# Checks of the sequence compiler and the parameter tools against the Python tools
# (fprime-seqgen, fprime-prm-write, fprime-prm-decode). Run by `scripts/check.sh compare` from the
# repository root with FPRIME_GK, DICTIONARY, VENV and OUT set.
set -euo pipefail
: "${FPRIME_GK:?}" "${DICTIONARY:?}" "${VENV:?}" "${OUT:?}"
mkdir -p "$OUT"


# Both parts compare binaries with those of `fprime-seqgen` and `fprime-prm-write` of the Python GDS;
# the fixture binaries are checked by `cargo test`.
echo "  -- generated sequences, fixture dictionary"
"$VENV/bin/python" tests/seq/differential.py --fprime-gk "$FPRIME_GK" --fixtures fixtures --out "$OUT/differential" \
    --count "${SEQ_COUNT:-1500}"

echo "  -- sequences and parameters of Ref"
PATH="$VENV/bin:$PATH" "$VENV/bin/python" tests/seq/ref.py --fprime-gk "$FPRIME_GK" --dictionary "$DICTIONARY" --out "$OUT/ref"
