#!/usr/bin/env python3
"""ADR-131 verifier policy A, end to end against a loopback gcsfake (or any store with the drive-test/ prefix). Stdlib only.

Needs: a running gcsfake seeded with a dual-signed chain under drive-test/ (keys/sc-ed25519.pub, keys/sc-mldsa65.pub, seq 1),
env POLICY_A_PINS (comma-separated fingerprints of the signing keys), POLICY_A_BIN (drive binary built against the fake mock
clone), POLICY_A_PUBLISH (shell command that publishes a NEW signed head to the same store), POLICY_A_WORK (scratch dir).
Only fingerprints are used here; no key material is read or printed.
Cases: good pin (fast + mock cold join, refresh), bad pin, missing pin, rollback, lab escape. Prints one JSON line per case and PASS/FAIL."""
import json, os, shutil, subprocess, sys, time

BIN, PINS, PUB, W = os.environ["POLICY_A_BIN"], os.environ["POLICY_A_PINS"], os.environ["POLICY_A_PUBLISH"], os.environ["POLICY_A_WORK"]
BASE = {k: v for k, v in os.environ.items() if not k.startswith("SEEDDRIVE_")}
FAILS = []


def up(name, env, extra=(), seconds=None):
    d = f"{W}/{name}"
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d)
    return d


def join(d, env, engine=None):
    e = {**BASE, **env}
    if engine:
        e["SEEDDRIVE_COLD"] = engine
    t = time.time()
    r = subprocess.run([BIN, "up", "--root", f"{d}/root", "--state", f"{d}/state", "--auth", "env", "--store-prefix", "drive-test/", "--join-only"], capture_output=True, text=True, env=e)
    return r, time.time() - t


def log(d, ev):
    try:
        return [json.loads(x) for x in open(f"{d}/state/log.jsonl") if json.loads(x)["ev"] == ev]
    except FileNotFoundError:
        return []


def files(d):
    n = 0
    for _, _, fs in os.walk(f"{d}/root"):
        n += len(fs)
    return n


def check(name, ok, **info):
    print(json.dumps({"case": name, "verdict": "PASS" if ok else "FAIL", **info}), flush=True)
    if not ok:
        FAILS.append(name)


def head_state(d):
    try:
        return json.load(open(f"{d}/state/head-state.json"))
    except Exception:
        return None


def sigs(j):
    return sorted({(m.get("sig_verified"), m.get("sig_suite")) for m in j.get("manifests", [])}, key=str)


# 1 good pin: fast cold join, then the mock engine, then a refresh
for engine in (None, "mock"):
    d = up(f"good-{engine or 'fast'}", {})
    r, secs = join(d, {"SEEDDRIVE_VERIFY_PIN": PINS}, engine)
    m = log(d, "materialised")
    j = m[0]["d"] if m else {}
    st = head_state(d)
    check(f"good_pin_cold_{engine or 'fast'}", r.returncode == 0 and files(d) > 0 and sigs(j) and all(s[0] is True for s in sigs(j)) and st and st["last_seq"] >= 1,
          wall_s=round(secs, 2), files=files(d), sig=sigs(j), head_state_seq=st and st["last_seq"], engine=j.get("engine", "mock"), err=r.stderr[-200:])
good = f"{W}/good-fast"

# refresh under the pin: publish a new signed head, run the daemon until it refreshes
seq0 = head_state(good)["last_seq"]
subprocess.run(PUB, shell=True, check=True, capture_output=True, env=BASE)
dm = subprocess.Popen([BIN, "up", "--root", f"{good}/root", "--state", f"{good}/state", "--auth", "env", "--store-prefix", "drive-test/", "--poll-s", "1", "--quiet-ms", "300"],
                      env={**BASE, "SEEDDRIVE_VERIFY_PIN": PINS}, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
t_end = time.time() + 20
while time.time() < t_end and not log(good, "refreshed"):
    time.sleep(0.3)
dm.terminate()
dm.wait(10)
rf = log(good, "refreshed")
j = rf[0]["d"]["join"] if rf else {}
st = head_state(good)
check("good_pin_refresh", bool(rf) and sigs(j) and all(s[0] is True for s in sigs(j)) and st and st["last_seq"] > seq0,
      refresh_ms=rf and rf[0]["d"].get("refresh_ms"), head_check_ms=rf and rf[0]["d"].get("head_check_ms"), sig=sigs(j), head_state_seq=st and st["last_seq"], was=seq0)

# 2 bad pins: refused, nothing materialised, no state advanced
for name, pin in (("bad_pin_unknown_key", "0" * 63 + "1"), ("bad_pin_malformed", "abc"), ("missing_pin", "")):
    d = up(name, {})
    env = {"SEEDDRIVE_VERIFY_PIN": pin} if pin else {}
    r, _ = join(d, env)
    check(name, r.returncode != 0 and files(d) == 0 and head_state(d) is None, rc=r.returncode, err=r.stderr.strip()[-160:])

# 3 rollback: a state that already accepted a higher seq refuses the (validly signed) current head; output and state do not move
d = up("rollback", {})
os.makedirs(f"{d}/state")
json.dump({"last_seq": 999, "last_manifest": "x", "pq_cutover": False}, open(f"{d}/state/head-state.json", "w"))
r, _ = join(d, {"SEEDDRIVE_VERIFY_PIN": PINS})
st = head_state(d)
check("rollback_refused", r.returncode != 0 and files(d) == 0 and st["last_seq"] == 999 and "rollback" in r.stderr.lower(), rc=r.returncode, err=r.stderr.strip()[-160:])

# 4 lab escape: exactly `off`; anything else is an error
d = up("lab-off", {})
r, _ = join(d, {"SEEDDRIVE_VERIFY": "off"})
m = log(d, "materialised")
j = m[0]["d"] if m else {}
check("lab_off_joins_unverified", r.returncode == 0 and files(d) > 0 and not any(s[0] for s in sigs(j)) and head_state(d) is None and "WITHOUT verifying" in r.stderr,
      sig=sigs(j), warned="WITHOUT verifying" in r.stderr)
for v in ("OFF", "0", "false", "no"):
    d = up(f"lab-{v}", {})
    r, _ = join(d, {"SEEDDRIVE_VERIFY": v})
    check(f"lab_value_{v}_is_error", r.returncode != 0 and files(d) == 0, rc=r.returncode, err=r.stderr.strip()[-100:])

print("RESULT", "FAIL " + ",".join(FAILS) if FAILS else "ALL PASS")
sys.exit(1 if FAILS else 0)
