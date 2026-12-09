#!/usr/bin/env python3
"""ADR-131 D2 timing harness (minimal). Stdlib only. Nothing here runs a drive or touches a bucket unless you ask it to.

The D2 gate: a Mac edit is placed on the CI host within 5 s awake / 90 s asleep. The five hops (docs/research/adr131-d2-linux-drive-design.md s4):
  T0 Mac seal (layer signed) | T1 upload done (GCS timeCreated of incoming/<device>/<layer>/layer.json) | T2 SC head (generation time of head/<chain>)
  T3 relay or poll notice    | T4 placed on the CI host (probe sees the new content hash at the new mtime)

  d2_hops.py --plan                         print what a run needs and the commands (runs nothing)
  d2_hops.py --analyze hops.json [--asleep]  hop deltas + gate verdict from a hops file {"t0":ms,"t1":ms,"t2":ms,"t3":ms,"t4":ms,"offsets_ms":{"mac":n,"ci":n}}
                                            every time is epoch ms; offsets_ms are that host's clock minus the GCS Date header (subtracted before use)
  d2_hops.py --probe DIR REL HASH [--timeout S]   run ON the CI host (or the Linux VM): poll DIR/REL until its SHAKE-256/32 equals HASH, print {"t4":epoch_ms}
  d2_hops.py --offset                       GCS Date header offset of THIS host, ms (one HEAD to storage.googleapis.com; no credentials)
  d2_hops.py --self-test
The run itself (owner window, not started): Mac `seed-drive-d1 up` seals an edit (T0 from the `sealed` log line), the layer goes to incoming/, the SC integrates,
the CI-host daemon (Linux, overlay upper = ChangeSource) places it; T1/T2 are read from the bucket with `gcloud storage objects describe`, T3/T4 on the CI host.
Run D2 only when no D1 timing is being taken (the Linux VM competes for the same cores)."""
import argparse, hashlib, json, os, sys, time, urllib.request, urllib.error, email.utils

GATE_MS = {"awake": 5000, "asleep": 90000}
NAMES = [("t0", "t1", "seal -> upload"), ("t1", "t2", "upload -> SC head"), ("t2", "t3", "head -> notice"), ("t3", "t4", "notice -> placed")]


def analyze(h, asleep=False):
    off = h.get("offsets_ms", {})
    t = {k: h[k] - (off.get("mac", 0) if k == "t0" else off.get("ci", 0) if k in ("t3", "t4") else 0) for k in ("t0", "t1", "t2", "t3", "t4")}
    hops = {f"{b}-{a}": t[b] - t[a] for a, b, _ in NAMES}
    total = t["t4"] - t["t0"]
    gate = GATE_MS["asleep" if asleep else "awake"]
    return {"hops_ms": hops, "labels": {f"{b}-{a}": n for a, b, n in NAMES}, "total_ms": total, "gate_ms": gate, "verdict": "PASS" if total <= gate else "FAIL",
            "negative_hop": [k for k, v in hops.items() if v < 0]}


def offset_ms():
    t0 = time.time()
    try:
        r = urllib.request.urlopen("https://storage.googleapis.com/", timeout=10)
    except urllib.error.HTTPError as e:  # an anonymous GET of the service root answers 400/403 with a Date header: that is all we need
        r = e
    t1 = time.time()
    server = email.utils.parsedate_to_datetime(r.headers["Date"]).timestamp()
    return round(((t0 + t1) / 2 - server) * 1000)  # +-500 ms: the Date header has 1 s resolution


def probe(d, rel, want, timeout):
    end = time.time() + timeout
    p = os.path.join(d, rel)
    while time.time() < end:
        try:
            if hashlib.shake_256(open(p, "rb").read()).hexdigest(32) == want:
                return {"t4": int(time.time() * 1000), "mtime_ms": int(os.stat(p).st_mtime * 1000)}
        except OSError:
            pass
        time.sleep(0.02)
    return {"t4": None, "timeout": True}


def plan():
    return "\n".join([
        "needs: Mac drive daemon (default build), the Linux VM or CI host with the overlay build (devtools + xattr, diff-gate not approved),",
        "       a test chain under drive-test/ (throwaway key), gcloud login, NO other timing running.",
        "1. offsets:   d2_hops.py --offset   (on the Mac and on the CI host)",
        "2. CI host:   seed-drive-d1 up ... (overlay refresh_upper path) ; d2_hops.py --probe <base> <rel> <hash>   (started before the edit)",
        "3. Mac:       edit a file, read T0 from the `sealed` log line",
        "4. bucket:    gcloud storage objects describe gs://<bucket>/drive-test/incoming/<device>/<layer>/layer.json  -> timeCreated (T1); head/<chain> -> T2",
        "5. analyze:   d2_hops.py --analyze hops.json [--asleep]"])


def self_test():
    h = {"t0": 1000, "t1": 1500, "t2": 2800, "t3": 3000, "t4": 3400, "offsets_ms": {"mac": 0, "ci": 0}}
    a = analyze(h)
    assert a["total_ms"] == 2400 and a["verdict"] == "PASS" and not a["negative_hop"], a
    assert analyze({**h, "t4": 6500})["verdict"] == "FAIL"
    assert analyze({**h, "t4": 6500}, asleep=True)["verdict"] == "PASS"
    a = analyze({**h, "offsets_ms": {"mac": 0, "ci": 250}})
    assert a["total_ms"] == 2150, a  # the CI host's clock runs 250 ms ahead: t3/t4 pulled back
    import tempfile
    d = tempfile.mkdtemp(); open(os.path.join(d, "f"), "wb").write(b"x")
    assert probe(d, "f", hashlib.shake_256(b"x").hexdigest(32), 1)["t4"]
    assert probe(d, "f", "00", 0.1).get("timeout")
    print("self-test ok")


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--plan", action="store_true"); ap.add_argument("--analyze"); ap.add_argument("--asleep", action="store_true")
    ap.add_argument("--probe", nargs=3, metavar=("DIR", "REL", "HASH")); ap.add_argument("--timeout", type=float, default=120)
    ap.add_argument("--offset", action="store_true"); ap.add_argument("--self-test", action="store_true")
    a = ap.parse_args()
    if a.self_test: self_test()
    elif a.analyze: print(json.dumps(analyze(json.load(open(a.analyze)), a.asleep), indent=1))
    elif a.probe: print(json.dumps(probe(*a.probe[:2], a.probe[2], a.timeout)))
    elif a.offset: print(offset_ms())
    else: print(plan())
