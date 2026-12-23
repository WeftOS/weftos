#!/usr/bin/env python3
"""Print the workspace crates a change touches, for targeted CI tests.

  scripts/ci/affected-crates.py [--base REF] [--always CRATE,CRATE] [--max N]

Output: one package name per line (feed it to `scripts/build.sh test`). A crate is "touched" when a
changed file is under crates/<dir>/ (only). Crates pinned to the `esp` toolchain are skipped. The ALWAYS list (the
platform-sensitive foundation crates the cross-OS job also runs) is always included. If more than --max
crates changed (a sweeping refactor), only the ALWAYS set is printed and a note goes to stderr: a human
decides about a wider run (`workflow_dispatch` or the nightly job runs the whole workspace).

No base given: the base is the merge-base with origin/<default> if it resolves, else HEAD~1.
"""
import argparse, os, re, subprocess, sys

ALWAYS = ["clawft-rpc", "clawft-platform", "clawft-types", "clawft-cow-memory"]


def sh(*cmd):
    return subprocess.run(cmd, capture_output=True, text=True)


def package_name(manifest):
    try:
        text = open(manifest, encoding="utf-8").read()
    except OSError:
        return None
    m = re.search(r"^\[package\]\s*(?:\n(?!\[).*)*?\nname\s*=\s*\"([^\"]+)\"", text, re.M)
    return m.group(1) if m else None


def needs_esp_toolchain(crate_dir):
    """Firmware crates pin the Xtensa `esp` toolchain, which the CI image does not carry."""
    try:
        text = open(os.path.join(crate_dir, "rust-toolchain.toml"), encoding="utf-8").read()
    except OSError:
        return False
    return re.search(r"^channel\s*=\s*\"esp\"", text, re.M) is not None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base")
    ap.add_argument("--always", default=",".join(ALWAYS))
    ap.add_argument("--max", type=int, default=12)
    a = ap.parse_args()
    always = [c for c in a.always.split(",") if c]
    base = a.base
    if not base:
        for ref in ("origin/master", "origin/main", "HEAD~1"):
            r = sh("git", "merge-base", "HEAD", ref)
            if r.returncode == 0 and r.stdout.strip():
                base = r.stdout.strip()
                break
    if not base:
        print("affected-crates: no base; using the always set", file=sys.stderr)
        print("\n".join(always))
        return 0
    r = sh("git", "diff", "--name-only", f"{base}...HEAD")
    if r.returncode != 0:
        r = sh("git", "diff", "--name-only", base, "HEAD")
    changed = set()
    for path in r.stdout.splitlines():
        m = re.match(r"^(crates)/([^/]+)/", path)
        if not m:
            continue
        crate_dir = os.path.join(m.group(1), m.group(2))
        name = package_name(os.path.join(crate_dir, "Cargo.toml"))
        if name and needs_esp_toolchain(crate_dir):
            print(f"affected-crates: skipping {name}: needs the esp toolchain, not host-testable", file=sys.stderr)
        elif name:
            changed.add(name)
    if len(changed) > a.max:
        print(f"affected-crates: {len(changed)} crates changed (> {a.max}); running the always set only", file=sys.stderr)
        changed = set()
    out = always + sorted(changed - set(always))
    print("\n".join(out))
    return 0


if __name__ == "__main__":
    sys.exit(main())
