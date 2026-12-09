#!/usr/bin/env python3
"""Real unprivileged overlayfs -> a dump the Rust test `rt_recorded_real_overlay` replays (ADR-131 D2).
Run on a Linux host (the ARM VM): overlay_dump.py <out dir>.   Needs: unshare -Urm, overlay with userxattr.

It mounts an overlay in a user namespace, applies the edit script through the merged view, then records
  <out>/lower/        the base tree (the overlay never changes it)
  <out>/merged/       the merged view as the mount shows it
  <out>/upper.json    {rel: {t: file|dir|link|wh, mode, target, opaque, redirect}} read from the real upper dir
(whiteout = char device 0/0, opaque/redirect = the user.overlay.* xattrs). Temp files are removed at the end."""
import os, sys, stat, json, shutil, subprocess, tempfile

BIG = bytes((i * 2654435761 >> 13) & 255 for i in range(300 * 1024))


def w(root, rel, data, mode=0o644):
    p = os.path.join(root, rel)
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "wb") as f:
        f.write(data if isinstance(data, bytes) else data.encode())
    os.chmod(p, mode)


def inner(out, tmp):
    L, U, W, M = (os.path.join(tmp, d) for d in ("lower", "upper", "work", "merged"))
    for d in (L, U, W, M):
        os.makedirs(d)
    for rel, data, mode in [("README.md", "readme v1\n", 0o644), ("src/a.rs", "fn a() {}\n", 0o644), ("src/b.rs", "fn b() {}\n", 0o644),
                            ("src/deep/c.rs", "fn c() {}\n", 0o644), ("keep/k1", "k1\n", 0o644), ("keep/k2", "k2\n", 0o644),
                            ("old/x1", "x1\n", 0o644), ("old/x2", "x2\n", 0o644), ("bin/tool", "#!/bin/sh\n", 0o755),
                            ("same.txt", "same\n", 0o644), ("data/big.bin", BIG, 0o644)]:
        w(L, rel, data, mode)
    os.symlink("README.md", os.path.join(L, "link"))
    subprocess.run(["mount", "-t", "overlay", "overlay", "-o", f"userxattr,metacopy=off,lowerdir={L},upperdir={U},workdir={W}", M], check=True)
    # the edit script, through the merged view
    w(M, "src/a.rs", "fn a() { v2 }\n")
    w(M, "src/new.rs", "fn new() {}\n")
    w(M, "newdir/sub/f.txt", "nested new\n")
    os.remove(os.path.join(M, "src/b.rs"))
    shutil.rmtree(os.path.join(M, "old"))
    shutil.rmtree(os.path.join(M, "keep"))
    os.mkdir(os.path.join(M, "keep"))
    w(M, "keep/n", "replacement dir\n")
    os.chmod(os.path.join(M, "same.txt"), 0o755)
    os.chmod(os.path.join(M, "bin/tool"), 0o755)  # copy-up, no change
    os.symlink("src/a.rs", os.path.join(M, "ln2"))
    os.remove(os.path.join(M, "link"))
    os.symlink("src/new.rs", os.path.join(M, "link"))
    w(M, "data/big.bin", bytes((i * 2654435761 + 2 >> 13) & 255 for i in range(300 * 1024)))
    shutil.move(os.path.join(M, "src/deep"), os.path.join(M, "src/deeper"))  # EXDEV without redirect_dir: copy + delete
    # record
    up = {}
    for dp, dns, fns in os.walk(U):
        for n in dns + fns:
            p = os.path.join(dp, n)
            rel = os.path.relpath(p, U)
            st = os.lstat(p)

            def xa(name):
                try:
                    return os.getxattr(p, name, follow_symlinks=False).decode()
                except OSError:
                    return None

            if stat.S_ISCHR(st.st_mode) and st.st_rdev == 0:
                up[rel] = {"t": "wh"}
            elif stat.S_ISLNK(st.st_mode):
                up[rel] = {"t": "link", "target": os.readlink(p)}
            elif stat.S_ISDIR(st.st_mode):
                up[rel] = {"t": "dir", "opaque": xa("user.overlay.opaque") == "y", "redirect": xa("user.overlay.redirect")}
            else:
                up[rel] = {"t": "file", "mode": st.st_mode & 0o777}
    shutil.rmtree(out, ignore_errors=True)
    os.makedirs(out)
    shutil.copytree(L, os.path.join(out, "lower"), symlinks=True)
    shutil.copytree(M, os.path.join(out, "merged"), symlinks=True)
    json.dump(up, open(os.path.join(out, "upper.json"), "w"), indent=1, sort_keys=True)
    print(json.dumps({"upper_entries": len(up), "whiteouts": sum(1 for v in up.values() if v["t"] == "wh"), "opaque_dirs": sum(1 for v in up.values() if v.get("opaque")),
                      "redirects": sum(1 for v in up.values() if v.get("redirect")), "kernel": os.uname().release}))


def rmtree(p):
    subprocess.run(["chmod", "-R", "u+rwx", p], check=False)  # overlay's work/ dir is mode 000
    shutil.rmtree(p, ignore_errors=True)


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--inner":
        inner(sys.argv[2], sys.argv[3])
    else:
        out = os.path.abspath(sys.argv[1])
        tmp = tempfile.mkdtemp(prefix="d2dump-", dir="/tmp")
        try:
            subprocess.run(["unshare", "-Urm", sys.executable, os.path.abspath(__file__), "--inner", out, tmp], check=True)
        finally:
            rmtree(tmp)
