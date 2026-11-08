#!/usr/bin/env python3
"""ADR-131 D1: the whole harness as ONE command. Stdlib only.

  scripts/d1_run.py                         dry run (default): print the plan, check prerequisites, write and start nothing
  scripts/d1_run.py --dry-run [--bucket fake|rustfs]
  scripts/d1_run.py --loopback [--bucket fake|rustfs] [--kill-ms 120,400p]
                                            functional only (safe on a loaded box, NO timings): start a throwaway bucket,
                                            offline_kill points 1-3, bucket_kill4, refresh/join check, tear down, append a
                                            FUNCTIONAL section to /tmp/weftos-d1-status.md
  scripts/d1_run.py --real [--force] [-- <quiet_window.py args>]
                                            the quiet-window run: verify prerequisites, then exec scripts/quiet_window.py
  scripts/d1_run.py --build                 print (never run) the cargo lines for the default and devtools binaries
  scripts/d1_run.py --self-test             unit-test the plan builder (no network, no processes)

Environment for --real: GCS_TOKEN (taken from `gcloud auth print-access-token` when unset), D1_PUBLISH_CMD (a derived default is
used when unset), CLOUDSDK_PYTHON (set for gcloud automatically).
Loopback never touches other RustFS instances: its own instance, own data dir under the bench dir, own throwaway keys, 127.0.0.1
only, a free port in 19400-19499. It kills only the pids it started.
"""
import argparse, glob, json, os, shutil, signal, socket, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
CRATE = os.path.dirname(HERE)
T = "/Volumes/ai-models/research"
TARGET = f"{T}/seed-drive-d1-target"
FAKE_TARGET = f"{T}/seed-drive-d1-fake-target"
BENCH = f"{T}/seed-drive-d1-bench"
GCSFAKE = f"{BENCH}/gcsfake/gcsfake.py"
FAKE_MOCK = f"{BENCH}/gcsfake/mock"          # clone of the mesh mock with WEFT_GCS_BASE + publish-synth-bulk
FAKE_CRATE = f"{BENCH}/gcsfake/drive-crate"  # copy of this crate pointing at the clone
REAL_GCSMESH = f"{T}/weftos-mesh-mock/target/release/gcsmesh"
RUSTFS = f"{T}/rustfs-target/debug/rustfs"
STATUS = "/tmp/weftos-d1-status.md"
LOAD_MAX = 3.0  # quiet_window.py --load-max default; same rule: 1-minute load average
CLOUDSDK_PY = os.path.expanduser("~/.local/share/uv/python/cpython-3.12.15-macos-aarch64-none/bin/python3.12")
PORT_LO, PORT_HI = 19400, 19499
DEFAULT_KILL_MS = "120,400p"
REAL_STAGES = ["fsync", "edit_seal", "kill123", "cold", "git", "refresh", "kill4"]
NEEDS_TOKEN = {"cold", "git", "refresh", "kill4"}
NEEDS_PUBLISH = {"refresh", "kill4"}
NEEDS_DEV = {"fsync", "kill123", "kill4"}  # quiet_window: DEV binary
NEEDS_DEFAULT = {"edit_seal", "cold", "git", "refresh"}


def paths():
    return {
        "default": f"{TARGET}/release/seed-drive-d1.default",
        "devtools": f"{TARGET}/release/seed-drive-d1",
        "fake_default": f"{FAKE_TARGET}/release/seed-drive-d1.default",
        "fake_devtools": f"{FAKE_TARGET}/release/seed-drive-d1",
        "fake_gcsmesh": f"{FAKE_TARGET}/release/gcsmesh",
        "real_gcsmesh": REAL_GCSMESH,
        "rustfs": RUSTFS,
        "gcsfake": GCSFAKE,
    }


def build_lines():
    """The cargo lines (print only). The repo crate is its own workspace root; the fake pair builds the copy that points at the mock clone."""
    m = f"{CRATE}/Cargo.toml"
    return [
        ("default binary (no unsafe, no libc)", [
            f"CARGO_TARGET_DIR={TARGET} cargo build --release --manifest-path {m}",
            f"cp {TARGET}/release/seed-drive-d1 {TARGET}/release/seed-drive-d1.default"]),
        ("devtools binary (kill points, plain fsync; 2 unsafe lines)", [
            f"CARGO_TARGET_DIR={TARGET} cargo build --release --features devtools --manifest-path {m}"]),
        ("fake-target pair (loopback: crate pointing at the mock clone)", [
            f"rsync -a --delete {CRATE}/src/ {FAKE_CRATE}/src/",
            f"CARGO_TARGET_DIR={FAKE_TARGET} cargo build --release --manifest-path {FAKE_CRATE}/Cargo.toml",
            f"cp {FAKE_TARGET}/release/seed-drive-d1 {FAKE_TARGET}/release/seed-drive-d1.default",
            f"CARGO_TARGET_DIR={FAKE_TARGET} cargo build --release --features devtools --manifest-path {FAKE_CRATE}/Cargo.toml"]),
        ("fake-target gcsmesh (clone with publish-synth-bulk)", [
            f"CARGO_TARGET_DIR={FAKE_TARGET} cargo build --release --bin gcsmesh --manifest-path {FAKE_MOCK}/Cargo.toml"]),
    ]


def default_publish_cmd(env, paths_):
    """Derived D1_PUBLISH_CMD: a NEW head on the drive-test/ chain. The tag is unique per call (shell expands $(date +%s)).
    Derived from `gcsmesh publish-synth --help`, not exercised against the real bucket; override with D1_PUBLISH_CMD."""
    key = f" --head-key {env['D1_HEAD_KEY']}" if env.get("D1_HEAD_KEY") else ""
    return f"{paths_['real_gcsmesh']} --auth env --store-prefix drive-test/{key} publish-synth --tag d1-$(date +%s)"


def newest_src_mtime(crate=CRATE):
    ts = [os.path.getmtime(p) for p in glob.glob(f"{crate}/src/**/*.rs", recursive=True)]
    return max(ts) if ts else 0.0


def build_plan(mode, st):
    """Pure plan builder. `st` carries everything environmental so tests can fake it:
    exists(path)->bool, mtime(path)->float|None, load:float, env:dict, bucket:'fake'|'rustfs', force:bool, src_mtime:float, which(name)->str|None.
    Returns {'mode','bucket','load','load_max','quiet','binaries':[...],'env':[...],'stages':[{name,gate,cmds,needs,blocked:[reasons]}]}."""
    P = paths()
    exists, mtime, env = st["exists"], st.get("mtime", lambda p: None), st["env"]
    load, force, bucket = st["load"], st.get("force", False), st.get("bucket", "fake")
    quiet = load <= LOAD_MAX
    bins = []

    def b(label, key, used_by):
        p = P[key]
        e = exists(p)
        stale = bool(e and key not in ("gcsfake", "rustfs", "real_gcsmesh") and mtime(p) is not None and st.get("src_mtime") and mtime(p) < st["src_mtime"])
        bins.append({"label": label, "key": key, "path": p, "exists": e, "stale": stale, "used_by": used_by})
        return e

    ok = {}
    ok["default"] = b("default build", "default", "real: edit_seal cold git refresh")
    ok["devtools"] = b("devtools build", "devtools", "real: fsync kill123 kill4")
    ok["fake_default"] = b("fake-target default build", "fake_default", "loopback (not used directly; pair of the devtools one)")
    ok["fake_devtools"] = b("fake-target devtools build", "fake_devtools", "loopback: offline_kill, bucket_kill4, refresh/join")
    ok["fake_gcsmesh"] = b("fake-target gcsmesh (clone, publish-synth-bulk)", "fake_gcsmesh", "loopback: bucket_kill4, refresh/join")
    ok["real_gcsmesh"] = b("real gcsmesh (mesh-mock checkout)", "real_gcsmesh", "real: derived D1_PUBLISH_CMD")
    ok["gcsfake"] = b("gcsfake.py", "gcsfake", "loopback --bucket fake")
    ok["rustfs"] = b("rustfs binary (existence only)", "rustfs", "loopback --bucket rustfs")
    g2 = f"{HERE}/gcs2s3.py"
    ok["gcs2s3"] = exists(g2)
    bins.append({"label": "gcs2s3.py facade", "key": "gcs2s3", "path": g2, "exists": ok["gcs2s3"], "stale": False, "used_by": "loopback --bucket rustfs"})

    token = bool(env.get("GCS_TOKEN"))
    publish = bool(env.get("D1_PUBLISH_CMD"))
    envs = [
        {"name": "GCS_TOKEN", "set": token, "note": "real: cold git refresh kill4; --real fills it from `gcloud auth print-access-token` when unset"},
        {"name": "D1_PUBLISH_CMD", "set": publish, "note": "real: refresh kill4; --real derives a default from the real gcsmesh when unset"},
        {"name": "CLOUDSDK_PYTHON", "set": bool(env.get("CLOUDSDK_PYTHON")), "note": f"gcloud needs {CLOUDSDK_PY}; --real sets it for the gcloud call"},
    ]
    gcloud = st.get("which", lambda n: None)("gcloud")
    envs.append({"name": "gcloud on PATH", "set": bool(gcloud), "note": gcloud or "not found"})

    stages = []
    if mode in ("dry-run", "loopback"):
        need = ["fake_devtools", "fake_gcsmesh"] + (["gcsfake"] if bucket == "fake" else ["rustfs", "gcs2s3"])
        miss = [k for k in need if not ok[k]]
        gate = [f"missing binary/script: {k} ({P.get(k, k)})" for k in miss]
        bk = "gcsfake.py" if bucket == "fake" else "throwaway RustFS + gcs2s3.py facade"
        stages += [
            {"name": "L0 bucket", "gate": f"start the {bk} on a free 127.0.0.1 port in {PORT_LO}-{PORT_HI}", "blocked": [r for r in gate if "gcsfake" in r or "rustfs" in r or "gcs2s3" in r],
             "cmds": ([f"python3 {GCSFAKE} --port <free>"] if bucket == "fake" else
                      [f"RUSTFS_ACCESS_KEY=<throwaway> RUSTFS_SECRET_KEY=<throwaway> {RUSTFS} server --address 127.0.0.1:<free> {BENCH}/d1run-<pid>/work/rustfs-data",
                       f"S3_ACCESS_KEY=<throwaway> S3_SECRET_KEY=<throwaway> python3 {HERE}/gcs2s3.py --s3 http://127.0.0.1:<p> --make-bucket drive --listen 127.0.0.1:<free>"])},
            {"name": "L1 offline_kill 1-3", "gate": "kill -9 at points 1-3, correctness only", "blocked": [r for r in gate if "devtools" in r],
             "cmds": [f"D1_BIN={P['fake_devtools']} python3 {HERE}/offline_kill.py {n} <run>/work/kill{n}" for n in (1, 2, 3)]},
            {"name": "L2 bucket_kill4", "gate": "kill -9 into a refresh, redo hazard, vs the throwaway bucket", "blocked": gate,
             "cmds": [f"D1_BIN={P['fake_devtools']} GCSMESH_BIN={P['fake_gcsmesh']} D1_GCS_BASE=http://127.0.0.1:<free> D1_BENCH=<run> python3 {HERE}/bucket_kill4.py {' '.join(a.strip() for a in st.get('kill_ms', DEFAULT_KILL_MS).split(','))}"]},
            {"name": "L3 refresh/join", "gate": "cold join, new head, refresh, tree == independent join", "blocked": gate,
             "cmds": ["gcsmesh publish-synth-bulk (head 1) -> seed-drive-d1 up --join-only -> publish head 2 -> seed-drive-d1 up (wait 'refreshed') -> gcsmesh join oracle -> compare"]},
            {"name": "L4 teardown + status", "gate": "kill only started pids, delete own data dir, append FUNCTIONAL section", "blocked": [],
             "cmds": [f"append to {STATUS}"]},
        ]
    if mode in ("dry-run", "real"):
        pub = env.get("D1_PUBLISH_CMD") or default_publish_cmd(env, P)
        for s in REAL_STAGES:
            why = []
            if not quiet and not force:
                why.append(f"load {load:.1f} > {LOAD_MAX} (--real refuses without --force; a forced run is noisy)")
            if s in NEEDS_TOKEN and not token:
                why.append("GCS_TOKEN not set (--real will fetch it from gcloud; needs the login)")
            if s in NEEDS_PUBLISH and not publish:
                why.append("D1_PUBLISH_CMD not set (a derived default exists; needs the real gcsmesh)")
                if not ok["real_gcsmesh"]:
                    why.append(f"real gcsmesh missing ({REAL_GCSMESH})")
            if s in NEEDS_DEV and not ok["devtools"]:
                why.append(f"devtools binary missing ({P['devtools']})")
            if s in NEEDS_DEFAULT and not ok["default"]:
                why.append(f"default binary missing ({P['default']})")
            if s == "git" and stages[-1]["blocked"]:
                why.append("depends on the cold stage, which is blocked")
            stages.append({"name": f"R {s}", "gate": {"fsync": "F_FULLFSYNC vs fsync; ring ack cost", "edit_seal": "sealed <= 3 s after quiet", "kill123": "kill -9 points 1-3",
                                                    "cold": "cold materialise <= 15 s", "git": "warm git status <= 2x plain", "refresh": "refresh <= 1 s", "kill4": "kill -9 during refresh"}[s],
                           "blocked": why, "cmds": [f"quiet_window.py --only {s}" + (f"  (D1_PUBLISH_CMD={pub})" if s in NEEDS_PUBLISH else "")]})
    return {"mode": mode, "bucket": bucket, "load": load, "load_max": LOAD_MAX, "quiet": quiet, "binaries": bins, "env": envs, "stages": stages}


def real_state(bucket="fake", force=False, kill_ms=DEFAULT_KILL_MS):
    return {"exists": os.path.exists, "mtime": lambda p: os.path.getmtime(p) if os.path.exists(p) else None, "load": os.getloadavg()[0],
            "env": dict(os.environ), "bucket": bucket, "force": force, "src_mtime": newest_src_mtime(), "which": shutil.which, "kill_ms": kill_ms}


def render(plan):
    o = [f"d1_run plan  mode={plan['mode']}  bucket={plan['bucket']}",
         f"load average (1 min) {plan['load']:.2f} vs quiet threshold {plan['load_max']}: {'QUIET' if plan['quiet'] else 'LOADED -> real timings would be INCONCLUSIVE(noisy); --real refuses without --force'}",
         "", "binaries and scripts (existence; STALE = older than newest crates src/*.rs):"]
    for x in plan["binaries"]:
        o.append(f"  [{'ok ' if x['exists'] else 'MISSING'}{' STALE' if x['stale'] else ''}] {x['label']}: {x['path']}  <- {x['used_by']}")
    o += ["", "environment:"]
    for e in plan["env"]:
        o.append(f"  [{'set    ' if e['set'] else 'not set'}] {e['name']}: {e['note']}")
    o += ["", "stages (in order, one at a time):"]
    for s in plan["stages"]:
        o.append(f"  {s['name']}: {s['gate']}  => {'BLOCKED' if s['blocked'] else 'would run'}")
        for r in s["blocked"]:
            o.append(f"      blocked: {r}")
        for c in s["cmds"]:
            o.append(f"      $ {c}")
    return "\n".join(o)


def render_build():
    o = ["# print only; nothing is run. CARGO_TARGET_DIR points outside the repo."]
    for title, cmds in build_lines():
        o.append(f"# {title}")
        o += cmds
    return "\n".join(o)


# ---------------------------------------------------------------- process helpers
class Own:
    """Tracks the pids this run started; kills only those (their process groups)."""
    def __init__(self):
        self.procs = []

    def popen(self, *a, **k):
        k.setdefault("start_new_session", True)
        p = subprocess.Popen(*a, **k)
        self.procs.append(p)
        return p

    def stop(self, p, to=30):
        if p.poll() is None:
            for sig in (signal.SIGTERM, signal.SIGKILL):
                try:
                    os.killpg(p.pid, sig)
                except (ProcessLookupError, PermissionError):
                    break
                try:
                    p.wait(timeout=to)
                    break
                except subprocess.TimeoutExpired:
                    continue

    def stop_all(self):
        for p in reversed(self.procs):
            self.stop(p)


def free_port(lo, hi, taken=()):
    for p in range(lo, hi + 1):
        if p in taken:
            continue
        with socket.socket() as s:
            if s.connect_ex(("127.0.0.1", p)) != 0:
                return p
    raise RuntimeError(f"no free port in {lo}-{hi}")


def wait_port(p, to=240):
    t = time.time()
    while time.time() - t < to:
        with socket.socket() as s:
            if s.connect_ex(("127.0.0.1", p)) == 0:
                return
        time.sleep(0.3)
    raise RuntimeError(f"port {p} never opened")


def sh(b):
    import hashlib
    return hashlib.shake_256(b).hexdigest(32)


def tree_hash(root):
    out = {}
    for dp, _, fs in os.walk(root):
        for f in fs:
            p = os.path.join(dp, f)
            out[os.path.relpath(p, root)] = sh(open(p, "rb").read())
    return out


def start_bucket(kind, own, run):
    """-> base url for WEFT_GCS_BASE. Everything it starts is in `own`."""
    P = paths()
    if kind == "fake":
        port = free_port(PORT_LO + 50, PORT_HI)
        p = own.popen([sys.executable, P["gcsfake"], "--port", str(port)], stdout=subprocess.PIPE, text=True, stderr=subprocess.STDOUT)
        if not p.stdout.readline():
            raise RuntimeError("gcsfake did not start")
        return f"http://127.0.0.1:{port}"
    data = f"{run}/work/rustfs-data"
    os.makedirs(data)
    s3 = free_port(PORT_LO, PORT_LO + 49)
    ak, sk = "d1" + os.urandom(6).hex(), os.urandom(18).hex()
    log = open(f"{run}/logs/rustfs.log", "w")
    own.popen([RUSTFS, "server", "--address", f"127.0.0.1:{s3}", data], env=dict(os.environ, RUSTFS_ACCESS_KEY=ak, RUSTFS_SECRET_KEY=sk), stdout=log, stderr=subprocess.STDOUT)
    wait_port(s3)
    fp = free_port(PORT_LO + 50, PORT_HI)
    f = own.popen([sys.executable, f"{HERE}/gcs2s3.py", "--s3", f"http://127.0.0.1:{s3}", "--make-bucket", "drive", "--listen", f"127.0.0.1:{fp}"],
                  env=dict(os.environ, S3_ACCESS_KEY=ak, S3_SECRET_KEY=sk), stdout=subprocess.PIPE, text=True)
    if not f.stdout.readline():
        raise RuntimeError("gcs2s3 facade did not start")
    return f"http://127.0.0.1:{fp}"


# ---------------------------------------------------------------- loopback stages
def run_script(own, argv, env, log, timeout):
    """Run a harness script in its own session, killing its group on timeout. -> (rc, tail)"""
    with open(log, "w") as lf:
        p = own.popen(argv, env=env, stdout=lf, stderr=subprocess.STDOUT)
        try:
            rc = p.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            own.stop(p)
            rc = "TIMEOUT"
    return rc, open(log, errors="replace").read()[-600:]


def stage_offline_kill(own, run):
    P = paths()
    env = dict(os.environ, D1_BIN=P["fake_devtools"])
    res = {}
    for n in (1, 2, 3):
        rc, tail = run_script(own, [sys.executable, f"{HERE}/offline_kill.py", str(n), f"{run}/work/kill{n}"], env, f"{run}/logs/offline_kill{n}.log", 600)
        try:
            j = json.loads(open(f"{run}/logs/offline_kill{n}.log").read())
            res[f"point{n}"] = {"pass": bool(j.get("pass")), "killed_by_sigkill": j.get("killed_by_sigkill"), "layers_after_baseline": j.get("layers_after_baseline"), "check": j.get("check")}
        except ValueError:
            res[f"point{n}"] = {"pass": False, "rc": rc, "tail": tail[-200:]}
    return all(v["pass"] for v in res.values()), res


def stage_bucket_kill4(own, run, base, kill_ms):
    P = paths()
    env = dict(os.environ, D1_BIN=P["fake_devtools"], GCSMESH_BIN=P["fake_gcsmesh"], D1_GCS_BASE=base, D1_BENCH=run + "/work")
    args = [a for a in kill_ms.split(",") if a]
    rc, tail = run_script(own, [sys.executable, f"{HERE}/bucket_kill4.py", *args], env, f"{run}/logs/bucket_kill4.log", 1500)
    txt = open(f"{run}/logs/bucket_kill4.log", errors="replace").read()
    ok = rc == 0 and "RESULT: PASS" in txt
    return ok, {"rc": rc, "result_line": next((l for l in reversed(txt.splitlines()) if l.startswith("RESULT:")), tail[-200:])}


def stage_refresh_join(own, run, base):
    P = paths()
    wd = f"{run}/work/rj"
    root, state, oracle = f"{wd}/root", f"{wd}/state", f"{wd}/oracle"
    os.makedirs(root)
    pref = f"drive-test/rj-{os.getpid()}/"
    env = dict(os.environ, WEFT_GCS_BASE=base, GCS_TOKEN="x")
    env.pop("SEEDDRIVE_KILL", None)

    def mesh(*a):
        r = subprocess.run([P["fake_gcsmesh"], "--bucket", "drive", "--auth", "env", "--store-prefix", pref, *a], env=env, capture_output=True, text=True, timeout=300)
        if r.returncode:
            raise RuntimeError(f"gcsmesh {a[0]}: {r.stderr[-300:]}")
        return json.loads(r.stdout.strip().splitlines()[-1])["result"]

    def up(*flags):
        return own.popen([P["fake_devtools"], "up", "--root", root, "--state", state, "--bucket", "drive", "--auth", "env", "--store-prefix", pref, "--quiet-ms", "400", "--poll-s", "1", *flags],
                         env=env, stderr=open(f"{wd}/daemon.log", "ab"))

    def evs(ev):
        try:
            return [json.loads(l) for l in open(f"{state}/log.jsonl") if f'"ev":"{ev}"' in l]
        except FileNotFoundError:
            return []

    r = {}
    mesh("publish-synth-bulk", "--tag", "base", "--small", "40", "--big", "100000")
    p = up("--join-only")
    r["join_rc"] = p.wait(timeout=240)
    r["materialised"] = bool(evs("materialised"))
    mesh("join", "--cache", f"{oracle}1-cache", "--out", f"{oracle}1")
    r["join_tree_equals_oracle"] = tree_hash(root) == tree_hash(f"{oracle}1")
    h2 = mesh("publish-synth-bulk", "--tag", "up1", "--small", "30", "--big", "50000")
    p = up()
    t = time.time()
    while time.time() - t < 240 and not evs("refreshed"):
        time.sleep(0.2)
    r["refreshed"] = bool(evs("refreshed"))
    time.sleep(1.5)
    own.stop(p)
    mesh("join", "--cache", f"{oracle}2-cache", "--out", f"{oracle}2")
    r["refresh_tree_equals_oracle"] = tree_hash(root) == tree_hash(f"{oracle}2")
    s = subprocess.run([P["fake_devtools"], "status", "--root", root, "--state", state], capture_output=True, text=True, timeout=60)
    r["index_base_is_head2"] = bool(s.stdout.strip()) and json.loads(s.stdout).get("base") == h2["layer"]
    ok = r["join_rc"] == 0 and all(r[k] for k in ("materialised", "join_tree_equals_oracle", "refreshed", "refresh_tree_equals_oracle", "index_base_is_head2"))
    return ok, r


def _raise(signum, frame):
    raise KeyboardInterrupt(f"signal {signum}")  # so the finally block tears the bucket and daemons down


def loopback(a):
    P = paths()
    for sg in (signal.SIGALRM, signal.SIGTERM, signal.SIGHUP):  # an outer `alarm`/timeout must still clean up
        signal.signal(sg, _raise)
    plan = build_plan("loopback", real_state(a.bucket, kill_ms=a.kill_ms))
    missing = [s for st_ in plan["stages"] for s in st_["blocked"]]
    if missing:
        sys.exit("loopback cannot run:\n  " + "\n  ".join(sorted(set(missing))))
    ts = time.strftime("%Y%m%d-%H%M%S")
    run = f"{BENCH}/d1run-{os.getpid()}"
    os.makedirs(f"{run}/logs")
    os.makedirs(f"{run}/work")
    own = Own()
    results, load0 = {}, os.getloadavg()[0]
    try:
        base = start_bucket(a.bucket, own, run)
        print(f"bucket ({a.bucket}) at {base}; run dir {run}", flush=True)
        for name, fn in (("offline_kill_1-3", lambda: stage_offline_kill(own, run)),
                         ("bucket_kill4", lambda: stage_bucket_kill4(own, run, base, a.kill_ms)),
                         ("refresh_join", lambda: stage_refresh_join(own, run, base))):
            print(f"== {name}", flush=True)
            try:
                ok, d = fn()
                results[name] = {"verdict": "PASS" if ok else "FAIL", **({"detail": d} if isinstance(d, dict) else {})}
            except Exception as e:  # a harness error is not a design failure
                results[name] = {"verdict": "HARNESS_ERROR", "why": repr(e)}
            print("  ", json.dumps(results[name])[:500], flush=True)
    finally:
        own.stop_all()
        shutil.rmtree(f"{run}/work", ignore_errors=True)  # includes the throwaway RustFS data dir and the kill work dirs
    load1 = os.getloadavg()[0]
    with open(STATUS, "a") as f:
        f.write(f"\n## FUNCTIONAL loopback run {ts} (scripts/d1_run.py --loopback --bucket {a.bucket}; load {load0:.1f}->{load1:.1f}; NO timings, correctness only; logs {run}/logs)\n")
        for k, v in results.items():
            f.write(f"- {k}: **{v['verdict']}**" + (f" ({v['why']})" if v.get("why") else "") + "\n  " + json.dumps(v.get("detail", {}))[:700] + "\n")
    print("status appended to", STATUS)
    return 0 if all(v["verdict"] == "PASS" for v in results.values()) else 1


# ---------------------------------------------------------------- real
def gcloud_token():
    """Token from gcloud (sourcing the SDK first and pinning CLOUDSDK_PYTHON, per the owner's rule). Never printed."""
    script = ("for f in /opt/homebrew/share/google-cloud-sdk/path.zsh.inc ~/google-cloud-sdk/path.zsh.inc; do [ -f \"$f\" ] && source \"$f\"; done; "
              f"export CLOUDSDK_PYTHON={CLOUDSDK_PY}; gcloud auth print-access-token")
    r = subprocess.run(["zsh", "-c", script], capture_output=True, text=True, timeout=120)
    return r.stdout.strip() if r.returncode == 0 else None


def real(a, rest):
    st = real_state(force=a.force)
    env = dict(os.environ)
    plan = build_plan("real", st)
    errs = []
    P = paths()
    if not plan["quiet"] and not a.force:
        errs.append(f"load {plan['load']:.1f} > {LOAD_MAX}: refusing (a forced run is noisy and its timings are INCONCLUSIVE(noisy)); pass --force to override")
    for k in ("default", "devtools"):
        if not os.path.exists(P[k]):
            errs.append(f"missing {k} binary {P[k]}; see: d1_run.py --build")
    if errs:
        sys.exit("--real prerequisites failed:\n  " + "\n  ".join(errs))
    if a.force and not plan["quiet"]:
        print(f"WARNING: forced run at load {plan['load']:.1f}; results will be noisy.", file=sys.stderr)
    if not env.get("GCS_TOKEN"):
        tok = gcloud_token()
        if not tok:
            sys.exit("GCS_TOKEN not set and `gcloud auth print-access-token` failed (login pending?)")
        env["GCS_TOKEN"] = tok
    if not env.get("D1_PUBLISH_CMD"):
        if not os.path.exists(P["real_gcsmesh"]):
            sys.exit(f"D1_PUBLISH_CMD not set and the real gcsmesh is missing ({P['real_gcsmesh']}); set D1_PUBLISH_CMD")
        env["D1_PUBLISH_CMD"] = default_publish_cmd(env, P)
        print("D1_PUBLISH_CMD derived (not verified against the real bucket):", env["D1_PUBLISH_CMD"], file=sys.stderr)
    env.update(D1_BIN=P["default"], D1_BIN_DEV=P["devtools"], CLOUDSDK_PYTHON=CLOUDSDK_PY)
    argv = [sys.executable, f"{HERE}/quiet_window.py", "--load-max", str(LOAD_MAX), *rest]
    os.execve(sys.executable, argv, env)


# ---------------------------------------------------------------- self test
def self_test():
    import unittest

    def st(files=(), load=1.0, env=None, bucket="fake", force=False, src=100.0, mt=200.0):
        fs = set(files)
        return {"exists": lambda p: p in fs, "mtime": lambda p: mt, "load": load, "env": env or {}, "bucket": bucket, "force": force, "src_mtime": src, "which": lambda n: None}

    P = paths()
    ALL = [P[k] for k in P] + [f"{HERE}/gcs2s3.py"]

    class T(unittest.TestCase):
        def stage(self, plan, name):
            return next(s for s in plan["stages"] if s["name"] == name)

        def test_default_is_dry_and_lists_both_sections(self):
            p = build_plan("dry-run", st(ALL))
            names = [s["name"] for s in p["stages"]]
            self.assertEqual(names[:5], ["L0 bucket", "L1 offline_kill 1-3", "L2 bucket_kill4", "L3 refresh/join", "L4 teardown + status"])
            self.assertEqual([n for n in names if n.startswith("R ")], [f"R {s}" for s in REAL_STAGES])

        def test_load_blocks_real_unless_force(self):
            loaded = build_plan("real", st(ALL, load=7.0, env={"GCS_TOKEN": "x", "D1_PUBLISH_CMD": "y"}))
            self.assertFalse(loaded["quiet"])
            self.assertTrue(all(any("load 7.0" in r for r in s["blocked"]) for s in loaded["stages"]))
            forced = build_plan("real", st(ALL, load=7.0, env={"GCS_TOKEN": "x", "D1_PUBLISH_CMD": "y"}, force=True))
            self.assertTrue(all(not any("load" in r for r in s["blocked"]) for s in forced["stages"]))

        def test_threshold_is_inclusive(self):
            self.assertTrue(build_plan("real", st(ALL, load=LOAD_MAX))["quiet"])
            self.assertFalse(build_plan("real", st(ALL, load=LOAD_MAX + 0.01))["quiet"])

        def test_token_and_publish_gating(self):
            p = build_plan("real", st(ALL, load=1.0))
            blocked = {s["name"][2:]: s["blocked"] for s in p["stages"]}
            for s in NEEDS_TOKEN:
                self.assertTrue(any("GCS_TOKEN" in r for r in blocked[s]), s)
            for s in set(REAL_STAGES) - NEEDS_TOKEN:
                self.assertFalse(any("GCS_TOKEN" in r for r in blocked[s]), s)
            self.assertTrue(any("D1_PUBLISH_CMD" in r for r in blocked["refresh"]))
            self.assertFalse(any("D1_PUBLISH_CMD" in r for r in blocked["cold"]))
            ok = build_plan("real", st(ALL, load=1.0, env={"GCS_TOKEN": "t", "D1_PUBLISH_CMD": "c"}))
            self.assertEqual(self.stage(ok, "R refresh")["blocked"], [])
            self.assertEqual(self.stage(ok, "R git")["blocked"], [])
            self.assertEqual(self.stage(p, "R git")["blocked"][-1], "depends on the cold stage, which is blocked")

        def test_missing_binaries_block(self):
            p = build_plan("dry-run", st([x for x in ALL if x != P["fake_gcsmesh"] and x != P["devtools"]]))
            self.assertTrue(self.stage(p, "L2 bucket_kill4")["blocked"])
            self.assertTrue(any("devtools" in r for r in self.stage(p, "R fsync")["blocked"]))
            self.assertFalse(any("devtools" in r for r in self.stage(p, "R edit_seal")["blocked"]))

        def test_bucket_choice_changes_l0(self):
            f = build_plan("loopback", st(ALL, bucket="fake"))
            r = build_plan("loopback", st(ALL, bucket="rustfs"))
            self.assertIn("gcsfake", self.stage(f, "L0 bucket")["cmds"][0])
            self.assertEqual(len(self.stage(r, "L0 bucket")["cmds"]), 2)
            self.assertIn("19400-19499", r["stages"][0]["gate"])
            nr = build_plan("loopback", st([x for x in ALL if x != RUSTFS], bucket="rustfs"))
            self.assertTrue(self.stage(nr, "L0 bucket")["blocked"])
            nf = build_plan("loopback", st([x for x in ALL if x != RUSTFS], bucket="fake"))
            self.assertFalse(self.stage(nf, "L0 bucket")["blocked"])

        def test_stale_flag(self):
            p = build_plan("dry-run", st(ALL, src=300.0, mt=200.0))
            self.assertTrue(all(b["stale"] for b in p["binaries"] if b["exists"] and b["key"] in ("default", "devtools", "fake_default", "fake_devtools", "fake_gcsmesh")))
            self.assertFalse(any(b["stale"] for b in p["binaries"] if b["key"] in ("rustfs", "gcsfake", "gcs2s3")))
            p = build_plan("dry-run", st(ALL, src=100.0, mt=200.0))
            self.assertFalse(any(b["stale"] for b in p["binaries"]))

        def test_publish_cmd_derivation(self):
            c = default_publish_cmd({}, P)
            self.assertIn("--store-prefix drive-test/", c)
            self.assertIn("publish-synth --tag d1-$(date +%s)", c)
            self.assertIn("--head-key /k", default_publish_cmd({"D1_HEAD_KEY": "/k"}, P))

        def test_build_lines(self):
            txt = render_build()
            self.assertEqual(txt.count(f"CARGO_TARGET_DIR={TARGET} cargo build"), 2)
            self.assertIn("--features devtools", txt)
            self.assertNotIn("cargo test", txt)

        def test_render_has_sections(self):
            out = render(build_plan("dry-run", st(ALL)))
            for needle in ("quiet threshold", "binaries and scripts", "environment:", "stages (in order"):
                self.assertIn(needle, out)

        def test_ports_in_range(self):
            self.assertEqual((PORT_LO, PORT_HI), (19400, 19499))

    r = unittest.TextTestRunner(verbosity=1).run(unittest.defaultTestLoader.loadTestsFromTestCase(T))
    return 0 if r.wasSuccessful() else 1


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    g = ap.add_mutually_exclusive_group()
    g.add_argument("--dry-run", action="store_true", help="print the plan, write and start nothing (default)")
    g.add_argument("--loopback", action="store_true")
    g.add_argument("--real", action="store_true")
    g.add_argument("--build", action="store_true", help="print the cargo build lines (never runs them)")
    g.add_argument("--self-test", action="store_true")
    ap.add_argument("--bucket", choices=["fake", "rustfs"], default="fake")
    ap.add_argument("--kill-ms", default=DEFAULT_KILL_MS, help="bucket_kill4 points, comma separated; trailing p = simulated placement (loopback)")
    ap.add_argument("--force", action="store_true", help="--real: run although the load is above the quiet threshold (noisy)")
    a, rest = ap.parse_known_args()
    rest = [r for r in rest if r != "--"]
    if a.self_test:
        sys.exit(self_test())
    if a.build:
        print(render_build())
    elif a.loopback:
        sys.exit(loopback(a))
    elif a.real:
        real(a, rest)
    else:
        print(render(build_plan("dry-run", real_state(a.bucket, kill_ms=a.kill_ms))))


if __name__ == "__main__":
    main()
