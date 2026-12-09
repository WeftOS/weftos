#!/usr/bin/env python3
"""GCS JSON-API facade over an S3 bucket (RustFS). Stdlib only: AWS SigV4 is hand-rolled with hmac/hashlib/urllib.

Run (RustFS already listening on 127.0.0.1:$P with keys $AK/$SK):
  S3_ACCESS_KEY=$AK S3_SECRET_KEY=$SK scripts/gcs2s3.py --s3 http://127.0.0.1:$P --make-bucket drive --listen 127.0.0.1:19450
then point the daemon at it: WEFT_GCS_BASE=http://127.0.0.1:19450 GCS_TOKEN=x seed-drive-d1 up --bucket drive ... (fake-target build)
scripts/bucket_kill4.py does all of this, including a throwaway RustFS.

Why it exists: the weftos-mesh-mock Gcs client needs GCS semantics that S3 lacks: x-goog-generation on every object,
x-goog-if-generation-match with 412 on a mismatch (0 = only if absent), and the JSON list API. This facade speaks the
same subset as gcsfake.py:
  GET/HEAD /<bucket>/<object>   (Range supported)   PUT (x-goog-if-generation-match)   DELETE
  GET /storage/v1/b/<bucket>/o?prefix=&pageToken=&maxResults=    (fields= is ignored; the full item shape is returned)
Authorization from the client is ignored (GCS_TOKEN just has to be set).

HONEST LIMITATION: the compare-and-set is provided by THIS PROCESS, not by RustFS. Generations live in S3 user metadata
(x-amz-meta-gen, microseconds, strictly increasing per process) and every write (PUT, DELETE) runs under one process-wide
lock that does HEAD -> check precondition -> S3 write. That is atomic only among writers going through this one facade.
A second facade, or anything writing to the bucket directly over S3, bypasses it and can race. RustFS's own conditional
writes are not used. So this proves the drive's behaviour against a real S3 store's durability and listing, not S3-level CAS.
"""
import argparse, datetime, hashlib, hmac, http.client, json, os, re, sys, threading, time, urllib.parse
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler

REGION = "us-east-1"
LOCK = threading.Lock()      # serialises every write: this is the facade's CAS
LAST_GEN = [0]
LISTCACHE = {}               # (bucket, key, etag) -> (gen, created_ms, size)
CFG = {}


# ---- SigV4 ----
def _h(k, msg):
    return hmac.new(k, msg.encode(), hashlib.sha256).digest()


def s3_call(method, bucket, key, query=None, body=b"", headers=None):
    """One signed S3 request (path style). Returns (status, headers dict lower-cased, body bytes)."""
    host = CFG["host"]
    path = "/" + bucket + ("/" + urllib.parse.quote(key, safe="/-_.~") if key else "")
    q = sorted((query or {}).items())
    cq = "&".join(f"{urllib.parse.quote(str(k), safe='-_.~')}={urllib.parse.quote(str(v), safe='-_.~')}" for k, v in q)
    now = datetime.datetime.now(datetime.timezone.utc)
    amz, day = now.strftime("%Y%m%dT%H%M%SZ"), now.strftime("%Y%m%d")
    ph = hashlib.sha256(body).hexdigest()
    hd = {"host": host, "x-amz-content-sha256": ph, "x-amz-date": amz}
    for k, v in (headers or {}).items():
        hd[k.lower()] = str(v)
    names = sorted(hd)
    canon = "\n".join([method, path, cq, "".join(f"{n}:{hd[n].strip()}\n" for n in names), ";".join(names), ph])
    scope = f"{day}/{REGION}/s3/aws4_request"
    sts = "\n".join(["AWS4-HMAC-SHA256", amz, scope, hashlib.sha256(canon.encode()).hexdigest()])
    k = _h(_h(_h(_h(("AWS4" + CFG["sk"]).encode(), day), REGION), "s3"), "aws4_request")
    sig = hmac.new(k, sts.encode(), hashlib.sha256).hexdigest()
    hd["authorization"] = f"AWS4-HMAC-SHA256 Credential={CFG['ak']}/{scope}, SignedHeaders={';'.join(names)}, Signature={sig}"
    c = http.client.HTTPConnection(host, timeout=60)
    try:
        c.request(method, path + ("?" + cq if cq else ""), body=body if method in ("PUT", "POST") else None, headers=hd)
        r = c.getresponse()
        data = r.read()
        return r.status, {k.lower(): v for k, v in r.getheaders()}, data
    finally:
        c.close()


def next_gen():
    g = max(int(time.time() * 1e6), LAST_GEN[0] + 1)
    LAST_GEN[0] = g
    return g


def rfc3339(ms):
    t = ms / 1000.0
    return time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(t)) + ".%03dZ" % int(ms % 1000)


def meta_of(hdrs):
    return int(hdrs.get("x-amz-meta-gen", "0") or 0), int(hdrs.get("x-amz-meta-created", "0") or 0)


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, f, *a):
        if os.environ.get("GCS2S3_LOG"):
            super().log_message(f, *a)

    def send(self, code, body=b"", hdrs=None, head=False):
        self.send_response(code)
        hdrs = dict(hdrs or {})
        ln = hdrs.pop("_len", len(body))
        for k, v in hdrs.items():
            self.send_header(k, str(v))
        self.send_header("Content-Length", str(ln))
        self.end_headers()
        if not head:
            self.wfile.write(body)

    def parse(self):
        u = urllib.parse.urlsplit(self.path)
        return urllib.parse.unquote(u.path), urllib.parse.parse_qs(u.query)

    def split(self, path):
        b, _, n = path.lstrip("/").partition("/")
        return b, n

    def do_GET(self, head=False):
        try:
            path, q = self.parse()
            m = re.match(r"^/storage/v1/b/([^/]+)/o/?$", path)
            if m:
                return self.list(m.group(1), q)
            b, n = self.split(path)
            hdrs = {}
            if self.headers.get("Range"):
                hdrs["Range"] = self.headers["Range"]
            st, rh, data = s3_call("HEAD" if head else "GET", b, n, headers=hdrs)
            if st == 404:
                return self.send(404, b'{"error":"not found"}', head=head)
            if st not in (200, 206, 416):
                return self.send(500, f"s3 {st}".encode(), head=head)
            gen, _ = meta_of(rh)
            out = {"x-goog-generation": gen, "Content-Type": "application/octet-stream"}
            if "content-range" in rh:
                out["Content-Range"] = rh["content-range"]
            if head:
                out["_len"] = rh.get("content-length", "0")
            return self.send(st, b"" if head else data, out, head)
        except Exception as e:  # a 5xx makes the client retry
            return self.send(500, repr(e).encode())

    def do_HEAD(self):
        self.do_GET(head=True)

    def list(self, bucket, q):
        prefix = q.get("prefix", [""])[0]
        tok = q.get("pageToken", [""])[0]
        mx = int(q.get("maxResults", [200])[0])
        quer = {"list-type": "2", "prefix": prefix, "max-keys": str(mx)}
        if tok:
            quer["start-after"] = tok
        st, _, xml = s3_call("GET", bucket, "", query=quer)
        if st != 200:
            return self.send(500, f"s3 list {st}".encode())
        x = xml.decode()
        items = []
        for blk in re.findall(r"<Contents>(.*?)</Contents>", x, re.S):
            key = re.search(r"<Key>(.*?)</Key>", blk, re.S).group(1)
            key = key.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", '"').replace("&apos;", "'")
            etag = re.search(r"<ETag>(.*?)</ETag>", blk, re.S).group(1)
            ck = (bucket, key, etag)
            if ck not in LISTCACHE:  # ListObjectsV2 carries no user metadata: one HEAD per new object version
                hs, rh, _ = s3_call("HEAD", bucket, key)
                if hs != 200:
                    continue
                g, c = meta_of(rh)
                LISTCACHE[ck] = (g, c, int(rh.get("content-length", "0")))
            g, c, sz = LISTCACHE[ck]
            items.append({"name": key, "size": str(sz), "generation": str(g), "timeCreated": rfc3339(c)})
        out = {"items": items}
        if "<IsTruncated>true</IsTruncated>" in x and items:
            out["nextPageToken"] = items[-1]["name"]
        self.send(200, json.dumps(out).encode(), {"Content-Type": "application/json"})

    def do_PUT(self):
        try:
            path, _ = self.parse()
            n = int(self.headers.get("Content-Length") or 0)
            body = self.rfile.read(n) if n else b""
            b, name = self.split(path)
            pre = self.headers.get("x-goog-if-generation-match")
            with LOCK:
                hs, rh, _ = s3_call("HEAD", b, name)
                cur = meta_of(rh)[0] if hs == 200 else 0
                if pre is not None and int(pre) != cur:
                    return self.send(412, b'{"error":"conditionNotMet"}')
                g = next_gen()
                st, _, err = s3_call("PUT", b, name, body=body, headers={"x-amz-meta-gen": g, "x-amz-meta-created": int(time.time() * 1000)})
                if st != 200:
                    return self.send(500, f"s3 put {st} {err[:200]!r}".encode())
            self.send(200, json.dumps({"name": name, "bucket": b, "generation": str(g)}).encode(), {"x-goog-generation": g, "Content-Type": "application/json"})
        except Exception as e:
            self.send(500, repr(e).encode())

    def do_DELETE(self):
        try:
            path, _ = self.parse()
            b, name = self.split(path)
            pre = self.headers.get("x-goog-if-generation-match")
            with LOCK:
                hs, rh, _ = s3_call("HEAD", b, name)
                if hs != 200:
                    return self.send(404, b"")
                if pre is not None and int(pre) != meta_of(rh)[0]:
                    return self.send(412, b"")
                st, _, _ = s3_call("DELETE", b, name)
                if st not in (200, 204):
                    return self.send(500, f"s3 delete {st}".encode())
            self.send(204, b"")
        except Exception as e:
            self.send(500, repr(e).encode())


class Srv(ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        if not isinstance(sys.exc_info()[1], (ConnectionError, BrokenPipeError)):  # a client killed mid-request is routine here
            super().handle_error(request, client_address)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--listen", default="127.0.0.1:19450")
    ap.add_argument("--s3", required=True, help="S3 endpoint, e.g. http://127.0.0.1:19400 (path style, SigV4, us-east-1)")
    ap.add_argument("--make-bucket", action="append", default=[], help="create this bucket at startup (already-exists is fine)")
    a = ap.parse_args()
    CFG["host"] = urllib.parse.urlsplit(a.s3).netloc
    CFG["ak"], CFG["sk"] = os.environ["S3_ACCESS_KEY"], os.environ["S3_SECRET_KEY"]
    for b in a.make_bucket:
        for _ in range(120):  # a fresh RustFS opens its port before the store is ready (503 storage_quorum)
            try:
                st, _, body = s3_call("PUT", b, "")
            except OSError:
                st, body = 0, b"connect failed"
            if st not in (0, 503):
                break
            time.sleep(1)
        if st not in (200, 409):
            sys.exit(f"make-bucket {b}: S3 {st} {body[:200]!r}")
    host, port = a.listen.rsplit(":", 1)
    if host not in ("127.0.0.1", "localhost"):
        sys.exit("loopback only")
    s = Srv((host, int(port)), H)
    s.daemon_threads = True
    print(f"gcs2s3 on http://{a.listen} -> {a.s3}", flush=True)
    s.serve_forever()


if __name__ == "__main__":
    main()
