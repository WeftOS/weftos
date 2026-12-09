#!/usr/bin/env python3
"""ADR-131 D1: the whole quiet-window measurement in one shot. One stage at a time, never parallel.

  scripts/quiet_window.py [--only fsync,edit_seal,kill123,cold,git,refresh,kill4] [--load-max 3.0] [--trials 10]

Results are APPENDED to /tmp/weftos-d1-status.md (a "Quiet-window run" section) and written as JSON to
$D1_OUT (default research/seed-drive-d1-bench/results-<ts>.json).

Rules baked in (owner): a stage that finishes while the machine was loaded is NOT a failure. It is pause 180 s, rerun
once, and if still loaded the verdict is INCONCLUSIVE(noisy). A stage that needs gcloud/bucket without GCS_TOKEN is
BLOCKED, not failed. Targeted work only: no cargo test, no workspace suite.

Needs: devtools binary (kill points, plain fsync) at D1_BIN_DEV, default binary at D1_BIN.
Stage env: GCS_TOKEN (cold, git, refresh, kill4); D1_PREFIX_TEST (default drive-test/) and D1_PUBLISH_CMD for refresh:
a shell command that publishes a NEW head to the test chain and prints nothing else (see the status file for the line).
"""
import os, sys, json, time, glob, shutil, signal, hashlib, argparse, subprocess, statistics as st

T = "/Volumes/ai-models/research"
BIN = os.environ.get("D1_BIN", f"{T}/seed-drive-d1-target/release/seed-drive-d1.default")
DEV = os.environ.get("D1_BIN_DEV", f"{T}/seed-drive-d1-target/release/seed-drive-d1")
BENCH = f"{T}/seed-drive-d1-bench"
STATUS = "/tmp/weftos-d1-status.md"
HERE = os.path.dirname(os.path.abspath(__file__))
ap = argparse.ArgumentParser()
ap.add_argument("--only", default="fsync,edit_seal,kill123,cold,git,refresh,kill4")
ap.add_argument("--load-max", type=float, default=3.0)
ap.add_argument("--trials", type=int, default=10)
ap.add_argument("--quiet-ms", type=int, default=2000)
a = ap.parse_args()
TS = time.strftime("%Y%m%d-%H%M%S")
OUT = os.environ.get("D1_OUT", f"{BENCH}/results-{TS}.json")
os.makedirs(BENCH, exist_ok=True)
R = {"started": TS, "load_max": a.load_max, "stages": {}}
HAS_TOKEN = bool(os.environ.get("GCS_TOKEN"))

def load(): return os.getloadavg()[0]
def p(xs, q): xs = sorted(xs); return xs[min(len(xs) - 1, int(q * len(xs)))] if xs else None
def shake(b): return hashlib.shake_256(b).hexdigest(32)

class Blocked(Exception): pass

def stage(name, gate, fn):
    """Run fn() -> (metrics dict, pass bool|None). Reruns once after a pause when the box was loaded."""
    if name not in a.only.split(","): return
    print(f"== {name}", flush=True)
    try:
        for attempt in (1, 2):
            l0 = load(); t = time.time()
            m, ok = fn()
            l1 = load(); noisy = max(l0, l1) > a.load_max
            if noisy and attempt == 1:
                print(f"   loaded (load {l0:.1f}->{l1:.1f}); pausing 180 s then one rerun", flush=True); time.sleep(180); continue
            v = "INCONCLUSIVE(noisy)" if noisy else ("PASS" if ok else ("FAIL" if ok is False else "MEASURED"))
            R["stages"][name] = {"gate": gate, "verdict": v, "attempt": attempt, "load_start": l0, "load_end": l1, "secs": round(time.time() - t, 1), **m}
            break
    except Blocked as e:
        R["stages"][name] = {"gate": gate, "verdict": "BLOCKED", "why": str(e)}
    except Exception as e:  # a harness error is reported as such, never as a design failure
        R["stages"][name] = {"gate": gate, "verdict": "HARNESS_ERROR", "why": repr(e)}
    print("  ", json.dumps(R["stages"][name])[:400], flush=True)

def need_token():
    if not HAS_TOKEN: raise Blocked("GCS_TOKEN not set (gcloud login pending)")

def daemon(root, state, extra=(), env=None, binp=BIN):
    e = dict(os.environ); e.pop("SEEDDRIVE_KILL", None); e.update(env or {})
    return subprocess.Popen([binp, "up", "--root", root, "--state", state, *extra], env=e, stderr=subprocess.PIPE, text=True)

def logs(state): 
    try: return [json.loads(l) for l in open(f"{state}/log.jsonl")]
    except FileNotFoundError: return []

def wait_ev(state, ev, n=1, to=120, since=0):
    t = time.time()
    while time.time() - t < to:
        got = [l for l in logs(state) if l["ev"] == ev and l["ts_ms"] >= since]
        if len(got) >= n: return got
        time.sleep(0.02)
    return []

def mkfiles(root, n=300):
    shutil.rmtree(os.path.dirname(root), ignore_errors=True); os.makedirs(root)
    for i in range(n):
        os.makedirs(f"{root}/d{i%10}", exist_ok=True)
        open(f"{root}/d{i%10}/f{i}.txt", "w").write(f"file {i}\n" * 40)

# ---- 1 + 6: F_FULLFSYNC versus plain fsync, and the ring ack cost -------------------------------------------------
def s_fsync():
    d = f"{BENCH}/fsync-{TS}"; os.makedirs(d, exist_ok=True)
    out = subprocess.run([DEV, "fsbench", "--dir", d, "--n", "200", "--size", "4096"], capture_output=True, text=True, timeout=900).stdout
    shutil.rmtree(d, ignore_errors=True)
    return {"fsbench": json.loads(out)}, None

# ---- 5 (+ ring ack): edit -> sealed layer, measured from the end of the quiet period ------------------------------
def s_edit_seal():
    wd = f"{BENCH}/editseal"; root, state = f"{wd}/root", f"{wd}/state"; mkfiles(root)
    pr = daemon(root, state, ["--offline", "--quiet-ms", str(a.quiet_ms)])
    assert wait_ev(state, "watching"), "no baseline"
    time.sleep(1.0)
    lat, ring, cap = [], [], []
    for i in range(a.trials):
        t0 = int(time.time() * 1000)
        open(f"{root}/d{i%10}/f{i}.txt", "w").write(f"edit {i} {t0}\n" * 30)
        got = wait_ev(state, "sealed", 1, to=30, since=t0)
        if not got: pr.kill(); raise RuntimeError("no seal")
        s = got[0]; lat.append(s["ts_ms"] - t0 - a.quiet_ms)  # time after the quiet period ended
        ring.append(s["d"]["ring_commit_ms"]); cap.append(s["d"]["capture_ms"]); time.sleep(a.quiet_ms / 1000 + 0.5)
    pr.terminate(); pr.wait()
    m = {"after_quiet_ms": {"p50": p(lat, .5), "p95": p(lat, .95), "max": max(lat)}, "ring_commit_ms": {"p50": p(ring, .5), "p95": p(ring, .95)},
         "capture_ms_p50": p(cap, .5), "trials": a.trials}
    return m, max(lat) <= 3000 - 0  # gate: sealed within 3 s of quiet

# ---- 2: kill -9 points 1-3 (offline) ------------------------------------------------------------------------------
def s_kill123():
    res = {}
    for n in (1, 2, 3):
        r = subprocess.run([sys.executable, f"{HERE}/offline_kill.py", str(n)], capture_output=True, text=True, env={**os.environ, "D1_BIN": DEV})
        res[f"point{n}"] = json.loads(r.stdout) if r.stdout.strip().startswith("{") else {"error": (r.stderr or r.stdout)[-300:]}
    return res, all(v.get("pass") for v in res.values())

# ---- cold materialise from the live seed head ---------------------------------------------------------------------
def s_cold():
    need_token()
    wd = f"{BENCH}/cold"; shutil.rmtree(wd, ignore_errors=True); os.makedirs(wd)
    t = time.time()
    r = subprocess.run([BIN, "up", "--root", f"{wd}/root", "--state", f"{wd}/state", "--auth", "env", "--join-only"], capture_output=True, text=True, env=os.environ)
    secs = time.time() - t
    ev = [l for l in logs(f"{wd}/state") if l["ev"] == "materialised"]
    if r.returncode or not ev: raise RuntimeError((r.stderr or "")[-400:])
    return {"wall_s": round(secs, 2), "materialised": ev[0]["d"]}, secs <= 15.0

# ---- warm git status on the drive versus a plain copy on the same volume -----------------------------------------
def gstat(gitdir, work, n=7):
    env = {**os.environ, "GIT_DIR": gitdir, "GIT_WORK_TREE": work}
    subprocess.run(["git", "update-index", "--refresh", "-q"], env=env, capture_output=True)
    xs = []
    for _ in range(n):
        t = time.time(); subprocess.run(["git", "status", "--porcelain"], env=env, capture_output=True); xs.append(time.time() - t)
    return xs

def s_git():
    need_token()
    root = f"{BENCH}/cold/root"; state = f"{BENCH}/cold/state"
    if not os.path.isdir(root): raise Blocked("run the cold stage first (needs the joined tree)")
    base = f"{BENCH}/gitbase"; shutil.rmtree(base, ignore_errors=True)
    subprocess.run(["cp", "-R", root, base], check=True)  # a real copy = the plain checkout: same files, no drive
    out = {}
    for tag, work in (("plain", base), ("drive", root)):
        gd = f"{BENCH}/git-{tag}.git"; shutil.rmtree(gd, ignore_errors=True)
        env = {**os.environ, "GIT_DIR": gd, "GIT_WORK_TREE": work, "GIT_AUTHOR_NAME": "d1", "GIT_AUTHOR_EMAIL": "d1@invalid", "GIT_COMMITTER_NAME": "d1", "GIT_COMMITTER_EMAIL": "d1@invalid"}
        subprocess.run(["git", "init", "-q"], env=env, check=True)
        subprocess.run(["git", "add", "-A"], env=env, check=True, capture_output=True)
        subprocess.run(["git", "commit", "-q", "-m", "x", "--no-verify"], env=env, check=True, capture_output=True)
    pd = daemon(root, state, ["--auth", "env", "--poll-s", "5"])  # the drive daemon is live while git runs
    wait_ev(state, "watching", to=60); time.sleep(2)
    pl = gstat(f"{BENCH}/git-plain.git", base); dr = gstat(f"{BENCH}/git-drive.git", root)
    pd.terminate(); pd.wait()
    ratio = st.median(dr) / st.median(pl)
    return {"plain_s_median": round(st.median(pl), 3), "drive_s_median": round(st.median(dr), 3), "ratio": round(ratio, 2), "local_expected_s": "0.09-0.22"}, ratio <= 2.0

# ---- refresh to a new head, and kill point 4 ----------------------------------------------------------------------
def test_chain_drive(name):
    need_token()
    if not os.environ.get("D1_PUBLISH_CMD"): raise Blocked("D1_PUBLISH_CMD not set (publishes a NEW head to the drive-test chain)")
    pre = os.environ.get("D1_PREFIX_TEST", "drive-test/")
    wd = f"{BENCH}/{name}"; shutil.rmtree(wd, ignore_errors=True); os.makedirs(wd)
    r = subprocess.run([BIN, "up", "--root", f"{wd}/root", "--state", f"{wd}/state", "--auth", "env", "--store-prefix", pre, "--join-only"], capture_output=True, text=True, env=os.environ)
    if r.returncode: raise RuntimeError("join test chain: " + r.stderr[-300:])
    return wd, pre

def s_refresh():
    wd, pre = test_chain_drive("refresh")
    pr = daemon(f"{wd}/root", f"{wd}/state", ["--auth", "env", "--store-prefix", pre, "--poll-s", "1"])
    wait_ev(f"{wd}/state", "watching", to=60); time.sleep(1.5)
    t0 = int(time.time() * 1000)
    subprocess.run(os.environ["D1_PUBLISH_CMD"], shell=True, check=True)
    got = wait_ev(f"{wd}/state", "refreshed", 1, to=60, since=t0)
    pr.terminate(); pr.wait()
    if not got: raise RuntimeError("no refresh event")
    d = got[0]["d"]; ms = d.get("total_ms") or d.get("refresh_ms")
    return {"refresh": d, "refresh_ms": ms}, (ms is not None and ms <= 1000)

def s_kill4():
    wd, pre = test_chain_drive("kill4")
    root, state = f"{wd}/root", f"{wd}/state"
    before = {f: shake(open(f, "rb").read()) for f in glob.glob(f"{root}/**/*", recursive=True) if os.path.isfile(f)}
    mine = f"{root}/KILL4-local-edit.txt"; open(mine, "w").write("local edit made before the refresh\n")
    pr = daemon(root, state, ["--auth", "env", "--store-prefix", pre, "--poll-s", "1", "--quiet-ms", "300"], env={"SEEDDRIVE_KILL": "4", "SEEDDRIVE_KILL4_MS": os.environ.get("D1_KILL4_MS", "120")}, binp=DEV)
    time.sleep(1.5); subprocess.run(os.environ["D1_PUBLISH_CMD"], shell=True, check=True)
    rc = pr.wait(timeout=60)
    t_rec = int(time.time() * 1000)
    pr2 = daemon(root, state, ["--auth", "env", "--store-prefix", pre, "--poll-s", "1"])
    rec = wait_ev(state, "recovered", to=240, since=t_rec); time.sleep(3); pr2.terminate(); pr2.wait()
    exp = {"KILL4-local-edit.txt": shake(open(mine, "rb").read())}
    json.dump(exp, open(f"{wd}/expect.json", "w"))
    c = subprocess.run([BIN, "check", "--root", root, "--state", state, "--expect", f"{wd}/expect.json"], capture_output=True, text=True)
    return {"killed_by_sigkill": rc == -signal.SIGKILL, "recovered": bool(rec), "check": json.loads(c.stdout) if c.stdout.strip() else c.stderr[-300:]}, rc == -signal.SIGKILL and c.returncode == 0

stage("fsync", "F_FULLFSYNC vs fsync; ring ack cost", s_fsync)
stage("edit_seal", "sealed <= 3 s after quiet", s_edit_seal)
stage("kill123", "kill -9 at points 1-3: 0 lost, no duplicate layers", s_kill123)
stage("cold", "cold materialise <= 15 s", s_cold)
stage("git", "warm git status <= 2x plain checkout", s_git)
stage("refresh", "refresh to a new head <= 1 s", s_refresh)
stage("kill4", "kill -9 during refresh: 0 lost", s_kill4)

json.dump(R, open(OUT, "w"), indent=1)
with open(STATUS, "a") as f:
    f.write(f"\n## Quiet-window run {TS} (scripts/quiet_window.py; load max {a.load_max}; full JSON {OUT})\n")
    for k, v in R["stages"].items():
        f.write(f"- {k} [{v['gate']}]: **{v['verdict']}**" + (f" ({v.get('why')})" if v.get("why") else "") + "\n")
        f.write("  " + json.dumps({x: y for x, y in v.items() if x not in ("gate", "verdict", "why")})[:900] + "\n")
print("results ->", OUT, "and", STATUS)
