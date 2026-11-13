#!/usr/bin/env bash
# Test for `scripts/build.sh test --test <name> / --lib`: dry-run only, no cargo.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
b="$here/build.sh"
pass=0; fail=0
ok() { if eval "$2"; then pass=$((pass+1)); else fail=$((fail+1)); echo "FAIL: $1"; fi; }
strip() { sed 's/\x1b\[[0-9;]*m//g'; }

base=$("$b" test clawft-weave --dry-run 2>&1 | strip)
ok "no option: generic dry-run line" '[[ $base == *"workspace test (nextest if available, else cargo test)"* ]]'
ok "no option: no target line" '[[ $base != *"test target(s)"* ]]'

t=$("$b" test clawft-weave --test leaf_floor_reset_rpc --dry-run 2>&1 | strip)
ok "--test shown" '[[ $t == *"test target(s): --test leaf_floor_reset_rpc"* ]]'
ok "--test nextest mapping" '[[ $t == *"cargo nextest run <scope> --test leaf_floor_reset_rpc"* ]]'
ok "--test cargo mapping" '[[ $t == *"cargo test <scope> --test leaf_floor_reset_rpc"* ]]'

l=$("$b" test clawft-weave --lib --filter foo --features x --no-fail-fast --ignored --dry-run 2>&1 | strip)
ok "--lib composes" '[[ $l == *"test target(s): --lib filter=foo features=x"* && $l == *"cargo test <scope> --lib -- foo"* ]]'

m=$("$b" test clawft-weave --test a --test b --dry-run 2>&1 | strip)
ok "--test repeatable" '[[ $m == *"--test a --test b"* ]]'
ok "--test needs a value" '[[ $("$b" test --test --dry-run 2>&1 | strip) == *"--test requires"* ]]'

# Every value-taking option must exit non-zero (2) with a clear message when
# its value is missing. (Never pass a following option here: before the fix
# it would be swallowed as the value and the command would really run.)
for spec in "test:--filter" "test:--test" "test:--test-filter" "test:--features" \
            "clippy:-p" "clippy:--package" "native:--features" "native:--profile" "install:--prefix" "clean-stale:--days"; do
    cmd=${spec%%:*}; opt=${spec#*:}
    out=$("$b" "$cmd" "$opt" 2>&1 </dev/null) && rc=0 || rc=$?
    out=$(printf '%s' "$out" | strip)
    ok "$cmd $opt (last): exits 2" '[ "$rc" -eq 2 ]'
    ok "$cmd $opt (last): message" '[[ $out == *"$opt requires"* ]]'
done
# clippy -p <crate> (repeatable), --all-targets accepted, --features composes.
c0=$("$b" clippy clawft-types --dry-run 2>&1 | strip)
c1=$("$b" clippy -p clawft-types --dry-run 2>&1 | strip)
ok "clippy -p == positional" '[[ $c1 == "$c0" ]]'
ok "clippy -p dry-run line" '[[ $c1 == *"cargo clippy --all-targets -p clawft-types"*"-- -D warnings"* ]]'
c2=$("$b" clippy -p clawft-types -p clawft-core --all-targets --features x --dry-run 2>&1 | strip)
ok "clippy -p repeatable" '[[ $c2 == *"-p clawft-types -p clawft-core"* ]]'
ok "clippy -p with features" '[[ $c2 == *"--features x"* && $c2 == *"-- -D warnings"* ]]'
ok "clippy --package alias" '[[ $("$b" clippy --package clawft-types --dry-run 2>&1 | strip) == "$c0" ]]'
ok "clippy -p needs a value" '[[ $("$b" clippy -p --dry-run 2>&1 | strip) == *"-p requires"* ]]'
cw=$("$b" clippy --dry-run 2>&1 | strip)
ok "clippy no option: workspace line unchanged" '[[ $cw == *"cargo clippy --all-targets --workspace -- -D warnings"* ]]'
echo "build-test-target: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
