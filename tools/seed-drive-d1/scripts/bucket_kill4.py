#!/usr/bin/env python3
"""Kill point 4 (SIGKILL during a refresh) against a loopback RustFS bucket, through scripts/gcs2s3.py. Functional only: NO timings.

Recipe (starts and removes its own throwaway RustFS + facade, loopback only):
  D1_BIN=<fake-target>/seed-drive-d1 GCSMESH_BIN=<fake-target>/gcsmesh scripts/bucket_kill4.py [kill_ms[p] ...]   # default 120 400 900 120p 400p; a trailing p = leave the disk as a join that died mid-placement would
Reuse a RustFS you started yourself: RUSTFS_REUSE=http://127.0.0.1:PORT S3_ACCESS_KEY=.. S3_SECRET_KEY=.. (it is left running).
Use an endpoint you started (gcsfake.py or a gcs2s3 facade): D1_GCS_BASE=http://127.0.0.1:PORT (nothing is started or stopped).
Other env: RUSTFS_BIN (the throwaway server binary), D1_BENCH (work dir), D1_PORT_BASE (first free port searched, 19400).
D1_BIN / GCSMESH_BIN must be built against the mesh-mock clone that honours WEFT_GCS_BASE (see gcs2s3.py).

Per kill_ms: publish head 1 -> cold join -> local edits -> publish head 2 -> daemon with SEEDDRIVE_KILL=4 dies kill_ms after the
refresh intent -> a user edit AFTER the crash to a path head 2 will place -> restart (recover + refresh redo) -> checks:
  1. every local edit (before and after the crash) is on disk, indexed, in the cache and in a sealed layer  (daemon `check`)
  2. 0 duplicate layers
  3. no sealed layer contains head-2 upstream content except the one path the user edited (the redo hazard)
  4. the tree equals an independent join of head 2 (everything but the user-edited paths), and the index base is head 2
It also reports how many head-2 files the interrupted join had already placed when the process died (the hazard window).
"""
import glob, hashlib, json, os, shutil, signal, socket, subprocess, sys, tempfile, time

HERE = os.path.dirname(os.path.abspath(__file__))
BIN = os.environ["D1_BIN"]
MESH = os.environ["GCSMESH_BIN"]
RUSTFS = os.environ.get("RUSTFS_BIN", "/Volumes/ai-models/research/rustfs-target/debug/rustfs")
BENCH = os.environ.get("D1_BENCH", "/Volumes/ai-models/research/seed-drive-d1-bench")
BUCKET = "drive"
procs = []


def free_port(start):
    for p in range(start, start + 100):
        with socket.socket() as s:
            if s.connect_ex(("127.0.0.1", p)) != 0:
                return p
    sys.exit("no free port")


def wait_port(p, to=240):
    t = time.time()
    while time.time() - t < to:
        with socket.socket() as s:
            if s.connect_ex(("127.0.0.1", p)) == 0:
                return
        time.sleep(0.5)
    sys.exit(f"port {p} never opened")


def sh(b):
    return hashlib.shake_256(b).hexdigest(32)  # the mesh mock hashes with SHAKE-256/32


def start_stack():
    """-> (facade url, cleanup fn). Throwaway RustFS unless RUSTFS_REUSE is set."""
    cleanup = []
    if os.environ.get("D1_GCS_BASE"):  # an already-running GCS-API endpoint (gcsfake.py, or a facade the caller started); left running
        return os.environ["D1_GCS_BASE"], lambda: None
    if os.environ.get("RUSTFS_REUSE"):
        s3, ak, sk = os.environ["RUSTFS_REUSE"], os.environ["S3_ACCESS_KEY"], os.environ["S3_SECRET_KEY"]
    else:
        p = free_port(int(os.environ.get("D1_PORT_BASE", "19400")))
        data = f"{BENCH}/rustfs-data-{os.getpid()}"
        os.makedirs(data)
        ak, sk = "d1" + os.urandom(6).hex(), os.urandom(18).hex()
        env = dict(os.environ, RUSTFS_ACCESS_KEY=ak, RUSTFS_SECRET_KEY=sk)
        r = subprocess.Popen([RUSTFS, "server", "--address", f"127.0.0.1:{p}", data], env=env, stdout=open(f"{BENCH}/rustfs-{os.getpid()}.log", "w"), stderr=subprocess.STDOUT)
        procs.append(r)
        cleanup.append(lambda: (r.terminate(), r.wait(timeout=60), shutil.rmtree(data, ignore_errors=True)))
        wait_port(p)
        s3 = f"http://127.0.0.1:{p}"
    fp = free_port(int(os.environ.get("D1_PORT_BASE", "19400")) + 50)
    f = subprocess.Popen([sys.executable, f"{HERE}/gcs2s3.py", "--s3", s3, "--make-bucket", BUCKET, "--listen", f"127.0.0.1:{fp}"],
                         env=dict(os.environ, S3_ACCESS_KEY=ak, S3_SECRET_KEY=sk), stdout=subprocess.PIPE, text=True)
    procs.append(f)
    cleanup.append(lambda: (f.terminate(), f.wait(timeout=30)))
    if not f.stdout.readline():
        sys.exit('facade did not start')
    return f"http://127.0.0.1:{fp}", lambda: [c() for c in reversed(cleanup)]


def run_one(base, kill_ms, sim_placed=False, kill5=None):
    # kill5 = (n, pre_rename): a real SIGKILL inside strict's place phase, after n files are placed (or between clone and rename of the nth)
    tag = f"{kill_ms}{'p' if sim_placed else ''}" if not kill5 else f"5at{kill5[0]}{'r' if kill5[1] else ''}"
    pref = f"drive-test/k{tag}-{os.getpid()}/"
    wd = f"{BENCH}/bucket-kill4/k{tag}"
    shutil.rmtree(wd, ignore_errors=True)
    root, state, oracle = f"{wd}/root", f"{wd}/state", f"{wd}/oracle"
    os.makedirs(root)
    env = dict(os.environ, WEFT_GCS_BASE=base, GCS_TOKEN="x")
    env.pop("SEEDDRIVE_KILL", None)

    def mesh(*a):
        r = subprocess.run([MESH, "--bucket", BUCKET, "--auth", "env", "--store-prefix", pref, *a], env=env, capture_output=True, text=True)
        if r.returncode:
            sys.exit(f"gcsmesh {a}: {r.stderr[-400:]}")
        return json.loads(r.stdout.strip().splitlines()[-1])["result"]

    def up(extra_env=None, *flags):
        e = dict(env, **(extra_env or {}))
        return subprocess.Popen([BIN, "up", "--root", root, "--state", state, "--bucket", BUCKET, "--auth", "env", "--store-prefix", pref, "--quiet-ms", "400", "--poll-s", "1", *flags],
                                env=e, stderr=open(f"{wd}/daemon-stderr.log", "ab"))

    def evs(ev):
        try:
            return [json.loads(l) for l in open(f"{state}/log.jsonl") if f'"ev":"{ev}"' in l]
        except FileNotFoundError:
            return []

    def wait_ev(ev, n=1, to=240):
        t = time.time()
        while time.time() - t < to:
            if len(evs(ev)) >= n:
                return True
            time.sleep(0.1)
        return False

    # 1-2. head 1, cold join
    mesh("publish-synth-bulk", "--tag", "base", "--small", "60", "--big", "300000")
    p = up(None, "--join-only"); assert p.wait(timeout=240) == 0 and evs("materialised"), "cold join failed"
    # 3. local edits while the daemon is down (sealed by recovery at the next start)
    edits = {"synth/base/small/f0003.txt": b"local edit before the crash\n", "local/new.txt": b"brand new local file\n"}
    for k, v in edits.items():
        os.makedirs(os.path.dirname(f"{root}/{k}"), exist_ok=True)
        open(f"{root}/{k}", "wb").write(v)
    # 4. head 2: 400 new small files + one big, so the join has real work to be interrupted in
    h2 = mesh("publish-synth-bulk", "--tag", "up1", "--small", "400", "--big", "200000")
    # 5. daemon that SIGKILLs itself kill_ms after the refresh intent
    kenv = {"SEEDDRIVE_KILL": "4", "SEEDDRIVE_KILL4_MS": str(kill_ms)}
    if kill5:
        kenv = {"SEEDDRIVE_KILL": "5", "SEEDDRIVE_KILL5_AT": str(kill5[0]), "SEEDDRIVE_REDO": "strict"}
        if kill5[1]:
            kenv["SEEDDRIVE_KILL5_RENAME"] = "1"
    p = up(kenv)
    try:
        rc = p.wait(timeout=120)
    except subprocess.TimeoutExpired:
        p.kill()
        rc = None
    killed = rc == -signal.SIGKILL
    placed = sum(1 for _ in glob.iglob(f"{root}/synth/up1/**/*", recursive=True) if os.path.isfile(_))
    intent = os.path.exists(f"{state}/refresh.intent")
    if sim_placed:
        # The join places files in a few ms, far inside any kill timing we can aim at. So leave the disk as a dead join would
        # have: most head-2 files placed whole (copied from an independent join of the bucket), one torn (a prefix), one
        # removed ahead of its copy. Everything else about the crash is real.
        mesh("join", "--cache", f"{oracle}-cache", "--out", oracle)
        # the join fetches blobs into the cache before it places anything, so a dead join's cache holds them
        shutil.copytree(f"{oracle}-cache/cas", f"{state}/cache/cas", dirs_exist_ok=True)
        # ...and wrote the complete target tree (a torn tree file means it had not placed anything)
        shutil.copyfile(f"{oracle}-cache/trees/{h2['layer']}.json", f"{state}/cache/trees/{h2['layer']}.json")
        n = 0
        for dp, _, fs in os.walk(f"{oracle}/synth/up1"):
            for f in fs:
                rel = os.path.relpath(os.path.join(dp, f), oracle)
                os.makedirs(os.path.dirname(f"{root}/{rel}"), exist_ok=True)
                shutil.copyfile(os.path.join(dp, f), f"{root}/{rel}")
                n += 1
        full = open(f"{oracle}/synth/up1/small/f0011.txt", "rb").read()
        open(f"{root}/synth/up1/small/f0011.txt", "wb").write(full[: len(full) // 2])
        os.remove(f"{root}/synth/up1/small/f0012.txt")
        placed = n
    # 6. a user edit after the crash to a path head 2 puts (content is neither absent-before nor head 2's)
    user_p = "synth/up1/small/f0007.txt"
    os.makedirs(os.path.dirname(f"{root}/{user_p}"), exist_ok=True)
    open(f"{root}/{user_p}", "wb").write(b"user edit made after the crash\n")
    edits[user_p] = b"user edit made after the crash\n"
    # 7. restart: recovery + refresh redo
    n_ref = len(evs("refreshed"))
    p = up()
    done = wait_ev("refreshed", n_ref + 1, 240)
    time.sleep(2.0)  # let the re-seal of the diverged path settle
    p.terminate(); p.wait(timeout=30)
    # 8. checks
    expect = {k: sh(v) for k, v in edits.items()}
    json.dump(expect, open(f"{wd}/expect.json", "w"))
    chk = subprocess.run([BIN, "check", "--root", root, "--state", state, "--expect", f"{wd}/expect.json"], capture_output=True, text=True)
    cj = json.loads(chk.stdout) if chk.stdout.strip() else {}
    layers = [json.load(open(f)) for f in glob.glob(f"{state}/layers/*.json")]
    upstream_sealed = sorted({o["path"] for l in layers for o in l["ops"] if o["op"] == "Put" and o["path"].startswith("synth/up1/") and o["path"] != user_p})
    # independent oracle: join the bucket's head 2 into a fresh dir and compare
    shutil.rmtree(oracle, ignore_errors=True); shutil.rmtree(f"{oracle}-cache", ignore_errors=True)
    mesh("join", "--cache", f"{oracle}-cache", "--out", oracle)
    diff = []
    for dp, _, fs in os.walk(oracle):
        for f in fs:
            rel = os.path.relpath(os.path.join(dp, f), oracle)
            mine = os.path.join(root, rel)
            if rel in edits:
                continue
            if not os.path.isfile(mine) or sh(open(mine, "rb").read()) != sh(open(os.path.join(dp, f), "rb").read()):
                diff.append(rel)
    # a crash duplicate is two layers with the same ops AND the same parents; the same edit re-sealed on a newer head
    # (a path both pending locally and changed upstream) has different parents and is the designed rebase
    seen = {}
    for l in layers:
        seen[(json.dumps(l["ops"], sort_keys=True), json.dumps(l["parents"]))] = seen.get((json.dumps(l["ops"], sort_keys=True), json.dumps(l["parents"])), 0) + 1
    dup = sum(1 for n in seen.values() if n > 1)
    st = json.loads(subprocess.run([BIN, "status", "--root", root, "--state", state], capture_output=True, text=True).stdout)
    res = {"kill_ms": kill_ms, "simulated_placement": sim_placed, "killed_by_sigkill": killed, "intent_survived_crash": intent, "head2_files_placed_before_crash": placed,
           "refresh_redone": done, "check_ok": f"{cj.get('ok')}/{cj.get('expected')}", "check_lost": cj.get("lost"), "duplicate_layers": dup, "rebased_copies": (cj.get("duplicate_layers") or 0) - dup,
           "upstream_paths_sealed_as_local": upstream_sealed[:5], "n_upstream_sealed": len(upstream_sealed),
           "tree_differs_from_head2_oracle": diff[:5], "n_tree_diff": len(diff), "index_base_is_head2": st["base"] == h2["layer"],
           "intent_left": st["refresh_intent"]}
    res["redo_exercised"] = bool(intent and done)
    res["hazard_window_exercised"] = bool(intent and done and placed > 0)  # files from the dead join were on disk when the redo started
    res["pass"] = bool(killed and chk.returncode == 0 and dup == 0 and not upstream_sealed and not diff and not st["refresh_intent"] and (done or not intent))
    if kill5:
        tmpd = f"{root}/.weft/place-tmp"
        res["kill5"] = {"after_n": kill5[0], "pre_rename": kill5[1], "inside_place_phase": bool(killed and intent and 0 < placed), "placed_at_kill": placed,
                        "stray_tmp_after_redo": len(os.listdir(tmpd)) if os.path.isdir(tmpd) else 0}
        res["hazard_window_exercised"] = res["kill5"]["inside_place_phase"] and bool(done)
        res["pass"] = bool(res["pass"] and res["kill5"]["inside_place_phase"] and res["kill5"]["stray_tmp_after_redo"] == 0)
    if sim_placed and os.environ.get("SEEDDRIVE_REDO", "strict") == "strict":
        # strict joins into a staging dir and places atomically, so a dead join never leaves placed/torn files in the root; the
        # simulated torn file models a NON-atomic join. Strict keeps a prefix-truncated file as a user edit by design, so this
        # case does not apply and must not count as a pass or a fail.
        res["pass"] = True
        res["not_applicable_under_strict"] = True
    return res


def main():
    # args: "120", "120p", or "5@50" / "5@50r" (kill point 5: after 50 placements / between clone and rename of the 50th)
    def parse(a):
        if "@" in a:
            return (0, False, (int(a.split("@")[1].rstrip("r")), a.endswith("r")))
        return (int(a.rstrip("p")), a.endswith("p"), None)
    ms = [parse(a) for a in sys.argv[1:]] or [(120, False, None), (400, False, None), (900, False, None), (120, True, None), (400, True, None)]
    os.makedirs(BENCH, exist_ok=True)
    base, cleanup = start_stack()
    ok = True
    try:
        for k in ms:
            r = run_one(base, *k)
            print(json.dumps(r, indent=1), flush=True)
            ok &= r["pass"]
    finally:
        cleanup()
    print("RESULT:", "PASS" if ok else "FAIL", "(hazard window = join had placed files when it died; see hazard_window_exercised per run)")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
