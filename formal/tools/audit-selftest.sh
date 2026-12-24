#!/bin/sh
# Negative control for tools/axiom-audit.sh: plant each kind of bad proof in a copy of the project and
# require the audit to reject it for that reason. A gate that only ever passes proves nothing.
# The copies live under .lake/selftest (ignored by git). Needs `lake` on PATH.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
work=$root/.lake/selftest
failed=0

# $1 case name, $2 text the audit must print, $3 Lean source to plant ("" for none),
# $4 "imported" to add the planted module to WeftGov.lean.
run_case() {
    dir=$work/$1
    rm -rf "$dir"
    mkdir -p "$dir"
    cp -R "$root/WeftGov" "$root/tools" "$dir/"
    cp "$root/WeftGov.lean" "$root/lakefile.toml" "$root/lake-manifest.json" \
        "$root/lean-toolchain" "$dir/"
    if [ -n "$3" ]; then
        printf '%s\n' "$3" >"$dir/WeftGov/Planted.lean"
    fi
    if [ "$4" = imported ]; then
        printf 'import WeftGov.Planted\n' | cat - "$dir/WeftGov.lean" >"$dir/WeftGov.lean.new"
        mv "$dir/WeftGov.lean.new" "$dir/WeftGov.lean"
    fi
    status=0
    sh "$dir/tools/axiom-audit.sh" >"$dir/audit.log" 2>&1 || status=$?
    # The control case must pass; every planted case must fail.
    if [ -z "$3" ]; then want=0; else want=1; fi
    if [ "$status" -ne 0 ]; then got=1; else got=0; fi
    if [ "$got" -eq "$want" ] && grep -q -F "$2" "$dir/audit.log"; then
        echo "ok   $1"
    else
        echo "FAIL $1: exit $status, expected text '$2' (log: $dir/audit.log)"
        failed=1
    fi
}

run_case clean "AUDIT OK" "" none
run_case sorry_in_source "sorry / native_decide found in sources" \
    'theorem planted : False := by sorry' imported
# Not spelled as the keyword, so the source search misses it: the build warning (--wfail) stops it.
run_case sorry_axiom "declaration uses" 'theorem planted : False := sorryAx False false' imported
# A theorem resting on a planted axiom: only the dependency walk inside Lean reports this.
run_case axiom_dependency "depends on forbidden axioms" \
    'axiom hidden : False
theorem planted : False := hidden' imported
run_case project_axiom "project declares an axiom" 'axiom planted : False' imported
run_case unimported_source "is not imported by WeftGov.lean" 'theorem planted : True := trivial' none

[ "$failed" -eq 0 ] || exit 1
echo "OK: the audit rejects every planted case"
