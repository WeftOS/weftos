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

# ---- dual-signed (v2, .sig2) chains, mixed chains, the post-quantum cutover. Needs POLICY_A_SIGNER (scratch signer), POLICY_A_GCSMESH, POLICY_A_KEYS (dir with the throwaway
# ed25519 + ml-dsa-65 key files and pubs, by name only), POLICY_A_PINS_ED / POLICY_A_PINS_ML (fingerprints), POLICY_A_FAKE (base url), POLICY_A_BUCKET.
if os.environ.get("POLICY_A_SIGNER"):
    SIGNER, GM, KD = os.environ["POLICY_A_SIGNER"], os.environ["POLICY_A_GCSMESH"], os.environ["POLICY_A_KEYS"]
    PED, PML, FAKE, BKT = os.environ["POLICY_A_PINS_ED"], os.environ["POLICY_A_PINS_ML"], os.environ["POLICY_A_FAKE"], os.environ["POLICY_A_BUCKET"]
    BOTH = f"{PED},{PML}"
    EDK, MLK = f"{KD}/d1-drive-test.key", f"{KD}/d1-drive-test-pq.wpqk"

    def gm(prefix, *a, head="v2"):
        hk = ["--head-key", EDK] + (["--mldsa-key", MLK] if head == "v2" else [])
        r = subprocess.run([GM, "--auth", "env", "--store-prefix", prefix, *hk, *a], capture_output=True, text=True, env=BASE)
        if r.returncode:
            raise RuntimeError(r.stderr[-300:])
        return json.loads(r.stdout)["result"]

    def put(prefix, key, path):
        r = subprocess.run([GM, "--auth", "env", "--store-prefix", prefix, "put-file", "--key", key, "--file", path], capture_output=True, text=True, env=BASE)
        if r.returncode:
            raise RuntimeError(r.stderr[-300:])

    def sign_layer(prefix, lid, kinds, corrupt=False):
        import urllib.request
        mf = f"{W}/_m"
        open(mf, "wb").write(urllib.request.urlopen(f"{FAKE}/{BKT}/{prefix}manifest/{lid}").read())
        for kind in kinds:
            out = f"{W}/_s"
            subprocess.run([SIGNER, kind, EDK, MLK, lid, mf, out], check=True)
            if corrupt and kind == "v2":
                doc = json.load(open(out))
                d = doc["dsig"]
                doc["dsig"] = d[:40] + ("B" if d[40] != "B" else "C") + d[41:]  # one changed character inside the dual signature
                json.dump(doc, open(out, "w"))
            put(prefix, f"manifest/{lid}.{'sig2' if kind == 'v2' else 'sig'}", out)

    def chain(name, layers):
        """layers: [(head_version, [sig kinds], corrupt)] oldest first; one store prefix per scenario, all under drive-test/."""
        prefix = f"drive-test/{name}/"
        put(prefix, "keys/sc-ed25519.pub", f"{KD}/d1-drive-test.pub")
        put(prefix, "keys/sc-mldsa65.pub", f"{KD}/d1-drive-test-pq.pub")
        for i, (hv, kinds, bad) in enumerate(layers):
            res = gm(prefix, "publish-synth-bulk", "--tag", f"{name}-{i}", "--small", "50", head=hv) if i == 0 else gm(prefix, "publish-synth", "--tag", f"{name}-{i}", head=hv)
            sign_layer(prefix, res["layer"], kinds, bad)
        return prefix

    def vjoin(name, prefix, env, state=None):
        d = up(name, {})
        if state:  # carry over only the reader's accepted-head state (a reader that already cut over), not the old drive's cache/index
            os.makedirs(f"{d}/state")
            shutil.copy(f"{state}/head-state.json", f"{d}/state/head-state.json")
        e = {**BASE, **env}
        r = subprocess.run([BIN, "up", "--root", f"{d}/root", "--state", f"{d}/state", "--auth", "env", "--store-prefix", prefix, "--join-only"], capture_output=True, text=True, env=e)
        m = log(d, "materialised")
        return d, r, (m[0]["d"] if m else {})

    ok2 = lambda d, r, j, suite: r.returncode == 0 and files(d) > 0 and sigs(j) and all(s == (True, suite) for s in sigs(j))

    p = chain("v2good", [("v2", ["v2"], False), ("v2", ["v2"], False)])
    d, r, j = vjoin("v2good", p, {"SEEDDRIVE_VERIFY_PIN": BOTH})
    check("v2_good_pin", ok2(d, r, j, "ed25519+ml-dsa-65/v2") and head_state(d)["pq_cutover"] is True, sig=sigs(j), head_state=head_state(d))
    v2_state = f"{d}/state"
    d, r, j = vjoin("v2good-mock", p, {"SEEDDRIVE_VERIFY_PIN": BOTH, "SEEDDRIVE_COLD": "mock"})
    check("v2_good_pin_mock_engine", ok2(d, r, j, "ed25519+ml-dsa-65/v2"), sig=sigs(j))

    d, r, j = vjoin("v2good-edonly", p, {"SEEDDRIVE_VERIFY_PIN": PED})
    check("v2_chain_ed_pin_only_refused", r.returncode != 0 and files(d) == 0 and head_state(d) is None, err=r.stderr.strip()[-140:])

    p = chain("v2badsig", [("v2", ["v2"], False), ("v2", ["v2"], True)])
    d, r, j = vjoin("v2badsig", p, {"SEEDDRIVE_VERIFY_PIN": BOTH})
    check("v2_one_bad_signature_refused", r.returncode != 0 and files(d) == 0 and head_state(d) is None and "dual signature" in r.stderr, err=r.stderr.strip()[-140:])

    p = chain("mixed-v1parent", [("v1", ["v1"], False), ("v2", ["v2"], False)])
    d, r, j = vjoin("mixed-v1parent", p, {"SEEDDRIVE_VERIFY_PIN": BOTH})
    check("mixed_v1_only_parent_under_v2_head_refused", r.returncode != 0 and files(d) == 0 and "cut over" in r.stderr, err=r.stderr.strip()[-160:])

    p = chain("mixed-bothsigs", [("v1", ["v1", "v2"], False), ("v2", ["v2"], False)])
    d, r, j = vjoin("mixed-bothsigs", p, {"SEEDDRIVE_VERIFY_PIN": BOTH})
    check("mixed_parent_with_both_sigs_ok", ok2(d, r, j, "ed25519+ml-dsa-65/v2"), sig=sigs(j))

    p = chain("mixed-v2parent-v1tip", [("v2", ["v2"], False), ("v1", ["v1"], False)])
    d, r, j = vjoin("mixed-v2parent-v1tip-fresh", p, {"SEEDDRIVE_VERIFY_PIN": BOTH})
    check("v1_tip_over_v2_parent_fresh_reader_ok", r.returncode == 0 and files(d) > 0 and head_state(d)["pq_cutover"] is False, sig=sigs(j))
    # a reader that already cut over (state latched by the v2 chain above) refuses the v1 head: no downgrade
    d, r, j = vjoin("downgrade-latched", p, {"SEEDDRIVE_VERIFY_PIN": BOTH}, state=v2_state)
    check("v1_head_after_latched_cutover_refused", r.returncode != 0 and files(d) == 0 and "downgrade" in r.stderr, err=r.stderr.strip()[-160:])

    # the out-of-band cutover env var
    p1 = chain("pq-v1only", [("v1", ["v1"], False)])
    d, r, j = vjoin("pq-v1-on", p1, {"SEEDDRIVE_VERIFY_PIN": BOTH, "SEEDDRIVE_REQUIRE_PQ": "on"})
    check("require_pq_on_refuses_v1_chain", r.returncode != 0 and files(d) == 0 and head_state(d) is None, err=r.stderr.strip()[-140:])
    d, r, j = vjoin("pq-v1-off", p1, {"SEEDDRIVE_VERIFY_PIN": BOTH, "SEEDDRIVE_REQUIRE_PQ": "off"})
    check("require_pq_off_accepts_v1_chain", r.returncode == 0 and files(d) > 0, sig=sigs(j))
    p2 = chain("pq-v2", [("v2", ["v2"], False)])
    d, r, j = vjoin("pq-v2-on", p2, {"SEEDDRIVE_VERIFY_PIN": BOTH, "SEEDDRIVE_REQUIRE_PQ": "on"})
    check("require_pq_on_accepts_v2_chain", ok2(d, r, j, "ed25519+ml-dsa-65/v2"), sig=sigs(j))
    for v in ("1", "true", "ON"):
        d, r, j = vjoin(f"pq-bad-{v}", p2, {"SEEDDRIVE_VERIFY_PIN": BOTH, "SEEDDRIVE_REQUIRE_PQ": v})
        check(f"require_pq_value_{v}_is_error", r.returncode != 0 and files(d) == 0, err=r.stderr.strip()[-100:])

print("RESULT", "FAIL " + ",".join(FAILS) if FAILS else "ALL PASS")
sys.exit(1 if FAILS else 0)
