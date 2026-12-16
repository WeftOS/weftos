//! `store.browse.*` for shared worktree trees (WO-069 into WO-067). Contract: section 11.1 of the
//! WO-069 worktree-visibility design report; `docs/adr/adr-126-mesh-object-store.md`.
//!
//! Three reads, all behind the same deny-by-default `store-browse.json` as plain browsing:
//! - the project's worktree list (`store.browse.ls` with `worktrees: true` on a project store):
//!   rule `prefixes: ["worktrees/"]` on that project store;
//! - one level of a worktree's shared tree (`store.browse.ls` on a worktree store): `prefix` is
//!   relative to the tree root, and needs the project rule above **and** a rule with
//!   `prefixes: [".wt/tree/"]` on that worktree store (the registry entry is read from the project
//!   store);
//! - one file of it (`store.browse.get` on a worktree store): `object` is a tree path, paged by
//!   `offset`/`length` on the bytes the library returned.
//!
//! There are two rule forms and no others. No wildcard and no exact-object form: the manifest
//! (`.wt/tree.manifest.json`, a sibling of `.wt/tree/`) and the bucket's `.wt/meta.json` are read
//! by the follower library inside the daemon, as the principal's governed read, and are never named
//! by a rule or returned.
//!
//! A worktree store is never listed or read raw for browsing. Every call goes through
//! `follower::{browse_registry, browse_ls, browse_get}` over [`Governed`], whose only reads are the
//! principal's own `list`/`head`/`get` on the project store (`worktrees/`) and on the one worktree
//! store asked for: the meta, the manifest, and on a `get` exactly one object. That object is pinned
//! by the adapter itself from the manifest bytes this request read ([`served_object`]): the object
//! the manifest names for the one path asked for (already checked against `store-browse.json`),
//! under the library's own servable rule (dangerous paths, protected editor and agent trees,
//! secret-looking names). Schema 1 names `.wt/tree/<path>`, schema 2 a pool object
//! `.wt/obj/sha256/..`; the pool is a hash-named store, and a hash is not a capability, so no other
//! pool object (the git bundle, a retiring object, the bytes of an unservable entry, another path's
//! object) is reachable, and the pinned object's bytes must hash to the manifest's SHA-256. Any
//! other key gets the same answer as a missing object without the store being asked (no existence
//! oracle), and the refusal goes in the store's activity log. So `.wt/git/`, `.wt/handoff.json`,
//! `.wt/base/`, `.wt/promoted.json`, the rest of the pool and the overlay are unreachable even if
//! the library were wrong. Registry signing is honoured: with
//! `WEFTOS_WT_REGISTRY_TRUSTED` set, only a verified entry is listed or browsed, and the same
//! `trust` map the follower verbs return is included.

use std::cell::RefCell;

use serde_json::{Value, json};
use weftos_store::follower::{browse_get, browse_ls, browse_registry};
use weftos_store::follower_browse::{BrowseEntry, MAX_GET_BYTES, served_object};
use weftos_store::overlay::{ObjectBackend, ObjectMeta, Result as S2Result, S2Error};
use weftos_store::promote::META_KEY;
use weftos_store::registry_sign::SIG_PREFIX;
use weftos_store::share::{MANIFEST_KEY, TREE_PREFIX, sha256_hex};
use weftos_store::share_fetch::REGISTRY_PREFIX;
use weftos_store::{BackendError, Principal, StoreError, StoreName};

use crate::store_browse::{ACTOR, BrowseError, GET_KIND, LS_KIND, R, RESULT_BUDGET, WITHHELD_FILTER};
use crate::store_browse_path as path;
use crate::store_browse_policy::Policy;
use crate::store_browse_store::BrowseStore;
use crate::store_worktree::{SignCfg, trust_json, trusted_entries};

/// Where the trust configuration comes from: the process environment in the daemon, a fixed value
/// in a test.
pub type SignSrc<'a> = &'a dyn Fn() -> Result<SignCfg, String>;

/// The request context every tree-view call shares: store, policy, signing source, caller, target.
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub store: &'a BrowseStore,
    pub policy: &'a Policy,
    pub sign: SignSrc<'a>,
    pub who: &'a Principal,
    pub name: &'a StoreName,
}

/// The environment's registry-signing configuration.
pub fn env_sign() -> Result<SignCfg, String> {
    SignCfg::from_env()
}

/// Why browsing refuses when the registry lives in its own store.
pub const REGISTRY_STORE_UNSUPPORTED: &str =
    "WEFTOS_WT_REGISTRY_STORE=1 puts the worktree registry in its own release store, which store.browse does not read; browsing worktrees is refused until that is decided";

/// The reads the follower library may make, as one principal, through the browse's read view.
struct Governed<'a> {
    store: &'a BrowseStore,
    who: &'a Principal,
    project: (String, StoreName),
    /// The one worktree store being browsed, when there is one.
    wt: Option<(String, StoreName)>,
    /// On a `get`, the tree path asked for (policy-checked in [`open`]); `None` reads no object.
    want: Option<String>,
    /// `(object, sha256)` the manifest read in this request names for `want`: the only object key
    /// the adapter serves. Set from the manifest bytes as they pass through.
    pinned: RefCell<Option<(String, String)>>,
    /// First store-level error (a refusal, an outage), so the caller can report its real code.
    err: RefCell<Option<StoreError>>,
}

fn unreachable_key(what: &str, bucket: &str, key: &str) -> S2Error {
    S2Error::Invalid(format!("browse does not read {what} {key:?} in {bucket}"))
}

/// Where a read may go.
enum Route<'a> {
    /// A governed read of the store, as the principal.
    Store(&'a StoreName),
    /// A worktree key that is not the meta, the manifest or the pinned object: answered as a
    /// missing object without asking the store.
    Unreachable,
}

impl Governed<'_> {
    fn route(&self, bucket: &str, key: &str, listing: bool) -> S2Result<Route<'_>> {
        if bucket == self.project.0 {
            return if key.starts_with(REGISTRY_PREFIX) || key.starts_with(SIG_PREFIX) { Ok(Route::Store(&self.project.1)) } else { Err(unreachable_key("the project store", bucket, key)) };
        }
        match &self.wt {
            Some((b, n)) if b == bucket && !listing => {
                let pinned = self.pinned.borrow().as_ref().is_some_and(|(k, _)| k == key);
                Ok(if key == META_KEY || key == MANIFEST_KEY || pinned { Route::Store(n) } else { Route::Unreachable })
            }
            _ => Err(unreachable_key("a bucket or key outside the shared tree:", bucket, key)),
        }
    }

    /// An unreachable key: recorded as a refusal, answered as absent whether or not it exists.
    fn absent<T>(&self, key: &str) -> S2Result<Option<T>> {
        if let Some((_, n)) = &self.wt {
            self.store.record_refusal(self.who, n, key, "browse: not the object the manifest names for the path asked for".into());
        }
        Ok(None)
    }

    /// Pin the object for `want` from the manifest bytes the library is about to parse.
    fn pin(&self, key: &str, data: &[u8]) {
        if key == MANIFEST_KEY {
            *self.pinned.borrow_mut() = self.want.as_deref().and_then(|p| served_object(data, p));
        }
    }

    /// The pinned object's bytes must be the content its manifest entry names.
    fn verify(&self, key: &str, data: &[u8]) -> S2Result<()> {
        match self.pinned.borrow().as_ref() {
            Some((k, sha)) if k == key && sha256_hex(data) != *sha => Err(S2Error::Backend(format!("checksum mismatch for {key}"))),
            _ => Ok(()),
        }
    }

    fn fail(&self, e: StoreError) -> S2Error {
        let m = e.to_string();
        self.err.borrow_mut().get_or_insert(e);
        S2Error::Backend(m)
    }
}

fn meta(m: weftos_store::ObjectMeta) -> ObjectMeta {
    ObjectMeta { key: m.key, size: m.size, etag: m.etag, modified_ms: 0 }
}

fn no_object(e: &StoreError) -> bool {
    matches!(e, StoreError::Backend(BackendError::NoObject(_)))
}

fn read_only<T>() -> S2Result<T> {
    Err(S2Error::Backend("browse is read-only".into()))
}

impl ObjectBackend for Governed<'_> {
    fn head(&self, bucket: &str, key: &str) -> S2Result<Option<ObjectMeta>> {
        let Route::Store(n) = self.route(bucket, key, false)? else { return self.absent(key) };
        match self.store.head(self.who, n, key) {
            Ok(m) => Ok(Some(meta(m))),
            Err(e) if no_object(&e) => Ok(None),
            Err(e) => Err(self.fail(e)),
        }
    }

    fn get(&self, bucket: &str, key: &str) -> S2Result<Option<Vec<u8>>> {
        let Route::Store(n) = self.route(bucket, key, false)? else { return self.absent(key) };
        match self.store.get(self.who, n, key) {
            Ok(d) => {
                if bucket != self.project.0 {
                    self.verify(key, &d)?;
                    self.pin(key, &d);
                }
                Ok(Some(d))
            }
            Err(e) if no_object(&e) => Ok(None),
            Err(e) => Err(self.fail(e)),
        }
    }

    fn list(&self, bucket: &str, prefix: &str) -> S2Result<Vec<ObjectMeta>> {
        let Route::Store(n) = self.route(bucket, prefix, true)? else { return Err(unreachable_key("a listing of", bucket, prefix)) };
        self.store.list(self.who, n, prefix).map(|v| v.into_iter().map(meta).collect()).map_err(|e| self.fail(e))
    }

    fn put(&self, _: &str, _: &str, _: &[u8]) -> S2Result<ObjectMeta> {
        read_only()
    }

    fn delete(&self, _: &str, _: &str) -> S2Result<()> {
        read_only()
    }

    fn put_cas(&self, _: &str, _: &str, _: &[u8], _: Option<&str>) -> S2Result<bool> {
        read_only()
    }

    fn copy(&self, _: &str, _: &str, _: &str, _: &str) -> S2Result<ObjectMeta> {
        read_only()
    }
}

/// What one request resolved to, before the library runs.
struct Open<'a> {
    g: Governed<'a>,
    sign: SignCfg,
    slug: Option<String>,
}

fn refuse(store: &BrowseStore, who: &Principal, name: &StoreName, asked: &str, e: BrowseError) -> BrowseError {
    store.record_refusal(who, name, asked, format!("{}: {}", e.code, e.message));
    e
}

/// Library error to a stable code; a store-level error behind it (grant, suspension, outage) wins.
fn from_s2(e: S2Error, g: &Governed<'_>) -> BrowseError {
    if let Some(s) = g.err.borrow_mut().take() {
        return crate::store_browse::from_store(s);
    }
    let code = match &e {
        S2Error::BadKey(_) => "invalid_path",
        S2Error::Invalid(m) if m.contains("is not in the shared tree") || m.contains("no such folder") => "not_found",
        S2Error::Invalid(_) | S2Error::Reserved(_) => "refused",
        _ => "store_error",
    };
    BrowseError { code, message: e.to_string(), roots: None }
}

/// Everything before the library call. `tree` is the relative path asked for, for a tree view.
#[allow(clippy::too_many_arguments)]
fn open<'a>(
    store: &'a BrowseStore,
    policy: &Policy,
    sign: SignSrc<'_>,
    who: &'a Principal,
    name: &StoreName,
    tree: Option<&str>,
    kind: &str,
    asked: &str,
) -> R<Open<'a>> {
    let project = name.project_store().ok_or_else(|| BrowseError::new("invalid_payload", "not a project or worktree store"))?;
    // Rule one, on the store asked for. Rule two, on the project store that holds the registry.
    if let Some(rel) = tree
        && !policy.allows(who, name, &format!("{TREE_PREFIX}{rel}"))
    {
        return Err(crate::store_browse::deny(store, policy, who, name, &format!("{TREE_PREFIX}{rel}")));
    }
    if !policy.allows(who, &project, REGISTRY_PREFIX) {
        return Err(crate::store_browse::deny(store, policy, who, &project, REGISTRY_PREFIX));
    }
    crate::store_browse::cheap_backend(store)?;
    if crate::store_worktree::registry_switch() {
        return Err(refuse(store, who, name, asked, BrowseError::new("unsupported", REGISTRY_STORE_UNSUPPORTED)));
    }
    let sign = sign().map_err(|m| refuse(store, who, name, asked, BrowseError::new("trust_config", m)))?;
    store.note(ACTOR, kind, who, name, asked);
    let (wt, slug) = match name {
        StoreName::Worktree { slug, .. } => (Some((name.bucket(), name.clone())), Some(slug.clone())),
        _ => (None, None),
    };
    let g = Governed { store, who, project: (project.bucket(), project), wt, want: None, pinned: RefCell::new(None), err: RefCell::new(None) };
    Ok(Open { g, sign, slug })
}

/// With a trusted-key file, the slug must be a verified (or, in audit mode, listed) entry.
fn require_trusted(o: &Open<'_>, store: &BrowseStore, name: &StoreName, asked: &str) -> R<()> {
    let (Some(slug), true) = (&o.slug, o.sign.has_trusted()) else { return Ok(()) };
    let ok = trusted_entries(&o.g, &o.g.project.0, &o.sign).map_err(|e| from_s2(e, &o.g))?;
    if ok.0.iter().any(|x| &x.slug == slug) {
        return Ok(());
    }
    Err(refuse(store, o.g.who, name, asked, BrowseError::new("untrusted", format!("{slug} is not a trusted registry entry"))))
}

fn trust_of(o: &Open<'_>) -> Value {
    let all = trust_json(&o.g, &o.g.project.0, &o.sign);
    match (&o.slug, all.as_object()) {
        (Some(s), Some(m)) if !m.contains_key("error") => m.get(s).map_or_else(|| json!({}), |t| json!({ s.clone(): t })),
        _ => all,
    }
}

fn json_len(v: &Value) -> usize {
    crate::store_browse::json_len(v)
}

/// `store.browse.ls` with `worktrees: true`: the project's worktrees, newest first.
pub fn ls_registry(store: &BrowseStore, policy: &Policy, sign: SignSrc<'_>, who: &Principal, name: &StoreName, after: Option<&str>, limit: usize) -> R<Value> {
    if !matches!(name, StoreName::Project { .. }) {
        return Err(BrowseError::new("invalid_payload", "worktrees needs a project store"));
    }
    let o = open(store, policy, sign, who, name, None, LS_KIND, REGISTRY_PREFIX)?;
    let mut r = browse_registry(&o.g, &o.g.project.0).map_err(|e| from_s2(e, &o.g))?;
    let mut unreadable = std::mem::take(&mut r.unreadable);
    if o.sign.has_trusted() {
        let (ok, refused) = trusted_entries(&o.g, &o.g.project.0, &o.sign).map_err(|e| from_s2(e, &o.g))?;
        r.worktrees.retain(|w| ok.iter().any(|x| x.slug == w.slug));
        unreadable.extend(refused);
    }
    unreadable.sort();
    unreadable.dedup();
    let start = match after {
        None => 0,
        Some(a) => r.worktrees.iter().position(|w| w.slug == a).map(|i| i + 1).ok_or_else(|| BrowseError::new("invalid_path", "after is not a worktree of this list"))?,
    };
    let (mut rows, mut truncated, mut used) = (Vec::<Value>::new(), false, 600 + json_len(&json!(unreadable)));
    for w in &r.worktrees[start..] {
        let v = serde_json::to_value(w).unwrap_or(Value::Null);
        let n = json_len(&v) + 1;
        if rows.len() >= limit || used + n > RESULT_BUDGET {
            truncated = true;
            break;
        }
        used += n;
        rows.push(v);
    }
    let next_after = if truncated { rows.last().and_then(|v| v["slug"].as_str()).map(str::to_owned) } else { None };
    Ok(json!({
        "view": "worktrees", "principal": who.to_string(), "store": name.to_string(),
        "worktrees": rows, "unreadable": unreadable, "truncated": truncated, "next_after": next_after,
        "trust": trust_json(&o.g, &o.g.project.0, &o.sign),
    }))
}

fn entry_value(e: &BrowseEntry) -> Value {
    serde_json::to_value(e).unwrap_or(Value::Null)
}

/// `store.browse.ls` on a worktree store: one level of the shared tree, folders first.
pub fn ls_tree(c: &Ctx<'_>, prefix: &str, after: Option<&str>, limit: usize) -> R<Value> {
    let Ctx { store, policy, sign, who, name } = *c;
    let asked = format!("{TREE_PREFIX}{prefix}");
    let o = open(store, policy, sign, who, name, Some(prefix), LS_KIND, &asked)?;
    require_trusted(&o, store, name, &asked)?;
    let slug = o.slug.clone().unwrap_or_default();
    let l = browse_ls(&o.g, &o.g.project.0, &slug, prefix).map_err(|e| refuse(store, who, name, &asked, from_s2(e, &o.g)))?;
    let start = match after {
        None => 0,
        Some(a) => l.entries.iter().position(|e| e.path == a).map(|i| i + 1).ok_or_else(|| BrowseError::new("invalid_path", "after is not an entry of this folder"))?,
    };
    let (mut entries, mut hidden, mut truncated) = (Vec::<Value>::new(), 0usize, false);
    let mut used = 900 + prefix.len() + json_len(&trust_of(&o));
    for e in &l.entries[start..] {
        let v = entry_value(e);
        // A name the dashboard's result filter would refuse is withheld, not posted.
        if path::trips_dashboard_filter(&v.to_string()) {
            hidden += 1;
            continue;
        }
        let n = json_len(&v) + 1;
        if entries.len() >= limit || used + n > RESULT_BUDGET {
            truncated = true;
            break;
        }
        used += n;
        entries.push(v);
    }
    let next_after = if truncated { entries.last().and_then(|v| v["path"].as_str()).map(str::to_owned) } else { None };
    Ok(json!({
        "view": "worktree_tree", "principal": who.to_string(), "store": name.to_string(), "prefix": prefix,
        "slug": l.slug, "branch": l.branch, "head": l.head, "state": l.state, "writer": l.writer,
        "doc_count": l.doc_count, "file_count": l.file_count, "updated_ms": l.updated_ms, "published_ms": l.published_ms,
        "entries": entries, "hidden": hidden, "library_truncated": l.truncated,
        "truncated": truncated, "next_after": next_after, "trust": trust_of(&o),
    }))
}

/// `store.browse.get` on a worktree store: one tree file, a window of at most `length` bytes.
pub fn get_tree(c: &Ctx<'_>, object: &str, offset: u64, length: u64) -> R<Value> {
    let Ctx { store, policy, sign, who, name } = *c;
    let asked = format!("{TREE_PREFIX}{object}");
    let mut o = open(store, policy, sign, who, name, Some(object), GET_KIND, &asked)?;
    // The one object this request may read is the one the manifest names for `object`.
    o.g.want = Some(object.to_owned());
    require_trusted(&o, store, name, &asked)?;
    let slug = o.slug.clone().unwrap_or_default();
    // The library reads whole objects, so ask for as much as it will ever return and page here.
    let mut f = browse_get(&o.g, &o.g.project.0, &slug, object, MAX_GET_BYTES).map_err(|e| refuse(store, who, name, &asked, from_s2(e, &o.g)))?;
    let data = f.data.take();
    let mut v = json!({
        "view": "worktree_tree", "principal": who.to_string(), "store": name.to_string(), "object": f.path,
        "slug": f.slug, "size": f.size, "sha256": f.sha256, "title": f.title, "uncommitted": f.uncommitted,
        "withheld": f.withheld, "trust": trust_of(&o),
    });
    let Some(data) = data else {
        for (k, x) in [("withheld_reason", json!(f.withheld_reason)), ("too_large", json!(true)), ("binary", Value::Null), ("content", Value::Null), ("cap", json!(f.cap))] {
            v[k] = x;
        }
        return Ok(v);
    };
    if offset > data.len() as u64 {
        return Err(BrowseError::new("invalid_payload", format!("offset {offset} is past the end ({} bytes)", data.len())));
    }
    let mut len = length as usize;
    loop {
        let (start, end) = crate::store_browse::window(&data, offset as usize, len);
        let mut out = v.clone();
        out["offset"] = json!(start);
        out["length"] = json!(end - start);
        out["eof"] = json!(end == data.len());
        out["too_large"] = json!(false);
        match crate::store_browse::printable(&data[start..end]) {
            Some(text) => {
                out["binary"] = json!(false);
                out["encoding"] = json!("utf-8");
                out["content"] = json!(text);
                // Credential-shaped text is withheld, never re-encoded past the dashboard's filter.
                if path::trips_dashboard_filter(&out.to_string()) {
                    out["encoding"] = Value::Null;
                    out["content"] = Value::Null;
                    out["withheld"] = json!(true);
                    out["withheld_reason"] = json!(WITHHELD_FILTER);
                }
            }
            None => {
                out["binary"] = json!(true);
                out["encoding"] = Value::Null;
                out["content"] = Value::Null;
            }
        }
        if json_len(&out) <= RESULT_BUDGET || len <= 1 {
            if path::trips_dashboard_filter(&out.to_string()) {
                return Err(BrowseError::new("invalid_path", "the object name would not pass the dashboard's result filter"));
            }
            return Ok(out);
        }
        len /= 2;
    }
}

/// The adapter for one request, with the policy and trust steps skipped, so a test can make the
/// reads a wrong library would make and see what the adapter itself allows.
#[cfg(test)]
pub(crate) fn governed_for_test<'a>(store: &'a BrowseStore, who: &'a Principal, name: &StoreName, want: Option<&str>) -> impl ObjectBackend + 'a {
    let project = name.project_store().expect("a worktree store");
    let wt = matches!(name, StoreName::Worktree { .. }).then(|| (name.bucket(), name.clone()));
    Governed { store, who, project: (project.bucket(), project), wt, want: want.map(str::to_owned), pinned: RefCell::new(None), err: RefCell::new(None) }
}
