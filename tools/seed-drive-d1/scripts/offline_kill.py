#!/usr/bin/env python3
"""Bucket-free kill -9 test for kill points 1-3 (ADR-131 D1). Correctness only; no timing claims.
usage: offline_kill.py <point 1|2|3> [workdir]"""
import os, sys, json, time, hashlib, signal, subprocess, shutil, glob
BIN = os.environ.get("D1_BIN", "/Volumes/ai-models/research/seed-drive-d1-target/release/seed-drive-d1")
pt = sys.argv[1]
wd = sys.argv[2] if len(sys.argv) > 2 else f"/Volumes/ai-models/research/seed-drive-d1-bench/kill{pt}"
shutil.rmtree(wd, ignore_errors=True)
root, state = f"{wd}/root", f"{wd}/state"
os.makedirs(root)
for i in range(200):
    os.makedirs(f"{root}/d{i%10}", exist_ok=True)
    open(f"{root}/d{i%10}/f{i}.txt", "w").write(f"file {i}\n" * 20)
open(f"{root}/big.bin", "wb").write(os.urandom(300 * 1024))
def sh(b): return hashlib.shake_256(b).hexdigest(32)  # the mock hashes with SHAKE-256/32
def h(p): return sh(open(p, "rb").read())
def start(kill=None, quiet=400):
    env = dict(os.environ); env.pop("SEEDDRIVE_KILL", None)
    if kill: env["SEEDDRIVE_KILL"] = str(kill)
    return subprocess.Popen([BIN, "up", "--offline", "--root", root, "--state", state, "--quiet-ms", str(quiet)], env=env, stderr=subprocess.PIPE, text=True)
def wait_log(ev, n=1, to=240):
    t = time.time()
    while time.time() - t < to:
        try:
            if sum(1 for l in open(f"{state}/log.jsonl") if f'"ev":"{ev}"' in l) >= n: return True
        except FileNotFoundError: pass
        time.sleep(0.1)
    return False
def layers(): return [json.load(open(p)) for p in glob.glob(f"{state}/layers/*.json")]
# 1. baseline
p = start(); assert wait_log("watching"), "no baseline"; p.terminate(); p.wait()
base_layers = len(layers())
# 2. edits under the kill point
edits = {"d3/f3.txt": b"edited small\n" * 10, "d4/new.txt": b"brand new\n", "big.bin": os.urandom(400 * 1024)}
p = start(kill=pt); assert wait_log("watching", 2), "no watch"
time.sleep(0.5)
for k, v in edits.items(): open(f"{root}/{k}", "wb").write(v)
rc = p.wait(timeout=60)
died_by_kill = rc == -signal.SIGKILL
expect = {k: sh(v) for k, v in edits.items()}
expect["d5/f5.txt"] = h(f"{root}/d5/f5.txt")
json.dump(expect, open(f"{wd}/expect.json", "w"))
# 3. recover
n_rec = sum(1 for l in open(f"{state}/log.jsonl") if '"ev":"recovered"' in l)  # count the ones already logged
p = start(); assert wait_log("recovered", n_rec + 1), "no recovery"; time.sleep(1.5); p.terminate(); p.wait()
r = subprocess.run([BIN, "check", "--root", root, "--state", state, "--expect", f"{wd}/expect.json"], capture_output=True, text=True)
ls = layers()
puts = {k: sum(1 for l in ls for o in l["ops"] if (o.get("Put") or o.get("put") or {}).get("path", o.get("path")) == k and ("Put" in o or o.get("op") == "put" or "ent" in o)) for k in edits}
names = [l["name"] for l in ls]
res = {"point": int(pt), "killed_by_sigkill": died_by_kill, "check_rc": r.returncode, "check": r.stdout.strip().replace("\n", " ")[:300],
       "layers_after_baseline": len(ls) - base_layers, "layer_names_unique": len(names) == len(set(names)), "put_counts_per_edit": puts,
       "pass": died_by_kill and r.returncode == 0 and len(names) == len(set(names))}
print(json.dumps(res, indent=1))
sys.exit(0 if res["pass"] else 1)
