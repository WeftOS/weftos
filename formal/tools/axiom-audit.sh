#!/bin/sh
# Fails if any theorem uses an axiom outside the permitted set, or any `sorry` exists in the sources.
set -eu
cd "$(dirname "$0")/.."
if grep -rn --include='*.lean' -E '\bsorry\b|native_decide|Lean\.ofReduceBool' WeftGov WeftGov.lean; then
  echo "FAIL: sorry / native_decide found in sources" >&2; exit 1
fi
out=$(lake env lean tools/AxiomAudit.lean)
echo "$out"
bad=$(echo "$out" | grep -o '\[.*\]' | tr -d '[]' | tr ',' '\n' | sed 's/^ *//' | grep -v -E '^(propext|Quot\.sound|Classical\.choice)$' | grep -v '^$' || true)
if [ -n "$bad" ]; then echo "FAIL: forbidden axioms: $bad" >&2; exit 1; fi
echo "OK: all theorems use only propext / Quot.sound / Classical.choice"
