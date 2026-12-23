#!/bin/sh
# Fails on any of: a `sorry` / `native_decide` in the sources (this covers `example`s, which leave no
# declaration behind), a build warning, or a failure of `tools/AxiomAudit.lean`, which decides inside
# Lean: no project `axiom`, no axiom outside the permitted set, every source imported, theorems found.
set -eu
cd "$(dirname "$0")/.."
if grep -rn --include='*.lean' -E '\bsorry\b|native_decide|Lean\.ofReduceBool' WeftGov WeftGov.lean; then
  echo "FAIL: sorry / native_decide found in sources" >&2; exit 1
fi
# Build first: the audit reads compiled files, and stale ones would hide a change.
lake build --wfail
lake env lean tools/AxiomAudit.lean
echo "OK: all declarations use only propext / Quot.sound / Classical.choice"
