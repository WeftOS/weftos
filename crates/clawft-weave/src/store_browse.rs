//! Read-only store browsing for the hosted dashboard (WO-067): the `store.browse.ls` and
//! `store.browse.get` dashboard actions. Contract: `docs/plans/adr-108-p2b-p3-contract.md`
//! section 6.
//!
//! The dashboard queues an action; it arrives in a heartbeat answer and its result goes back on
//! the existing result route ([`crate::dashboard_actions`]). Nothing else is added to the wire.
//!
//! Every request is decided twice, deny by default:
//! 1. `store-browse.json` ([`crate::store_browse_policy`]): the principal must hold a rule for
//!    that store whose prefix contains the name asked for.
//! 2. The store's own governed path, as that principal (its `list`, `head`, `get`):
//!    grant table, suspension, archive state, and the store's activity log. Never the operator
//!    listing (`list_as_operator`) that `store.ls` uses.
//!
//! Only reads are reachable from here: this module never holds the store service itself, only a
//! [`BrowseStore`] (`list`, `head`, `get` as the principal, plus the browse's own records), and
//! both payloads deny unknown fields (tests check both). The payload and the result never carry a
//! field name the dashboard refuses (`key`, `token`, `secret`, `password`): an object is
//! `object`, a listing entry is `name`. Text that would trip that filter is withheld, never
//! re-encoded to slip past it.
//!
//! Browsing needs a backend that describes and lists without reading object bytes (RustFS). On
//! the local file backend a listing reads every byte under the prefix, so every request there is
//! refused with `unsupported` before anything is read.
//!
//! Sizes follow the channel: an action result is at most 16384 bytes in the dashboard's table,
//! so a result is kept under [`RESULT_BUDGET`] and a read returns at most [`MAX_LENGTH`] bytes
//! per call, paged by `offset`.

use std::path::PathBuf;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use weftos_store::{BackendError, Principal, PrincipalKind, StoreError, StoreName};

use crate::dashboard_actions::{Action, ActionHandler, ActionOutcome};
use crate::store_browse_path as path;
use crate::store_browse_policy::Policy;
use crate::store_browse_store::BrowseStore;
use crate::store_browse_wt as wt;

/// List a folder of a store (or, with no `store`, the stores and roots the principal may browse).
pub const LS_KIND: &str = "store.browse.ls";
/// Read part of one object.
pub const GET_KIND: &str = "store.browse.get";
/// The only kinds this module answers. Both read.
pub const KINDS: [&str; 2] = [LS_KIND, GET_KIND];
/// Actor recorded on the chain for a browse request.
pub const ACTOR: &str = "dashboard";

/// Largest serialized result posted back (the dashboard keeps at most 16384 bytes).
pub const RESULT_BUDGET: usize = 12_000;
/// Bytes a read returns when `length` is not given.
pub const DEFAULT_LENGTH: u64 = 4096;
/// Most bytes one read returns; larger `length`s are clamped to it.
pub const MAX_LENGTH: u64 = 8192;
/// Objects larger than this are described, never fetched (the backend has no range read).
pub const FETCH_CEILING: u64 = 8 * 1024 * 1024;
/// Listing entries per page when `limit` is not given.
pub const DEFAULT_LIMIT: usize = 100;
/// Most listing entries per page.
pub const MAX_LIMIT: usize = 500;
/// `withheld_reason` when a window's text would trip the dashboard's field-name filter.
pub const WITHHELD_FILTER: &str = "dashboard_filter";

/// `store.browse.ls` payload.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LsPayload {
    pub principal: String,
    #[serde(default)]
    pub store: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub folders: bool,
    /// On a project store: list its shared worktrees instead of its objects (WO-069). Needs a
    /// `worktrees/` rule on that store. No `prefix`; `after` is the last slug of the previous page.
    #[serde(default)]
    pub worktrees: bool,
}

/// `store.browse.get` payload.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetPayload {
    pub principal: String,
    pub store: String,
    pub object: String,
    #[serde(default)]
    pub offset: Option<u64>,
    #[serde(default)]
    pub length: Option<u64>,
}

/// A refusal: a stable `code` for the page and a message for a person.
#[derive(Debug, Clone, PartialEq)]
pub struct BrowseError {
    pub code: &'static str,
    pub message: String,
    /// The principal's roots in the store, on `prefix_denied`, so the page can recover.
    pub roots: Option<Vec<String>>,
}

impl BrowseError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), roots: None }
    }
}

pub(crate) type R<T> = Result<T, BrowseError>;

fn invalid(m: impl Into<String>) -> BrowseError {
    BrowseError::new("invalid_payload", m)
}

pub(crate) fn from_store(e: StoreError) -> BrowseError {
    let code = match &e {
        StoreError::Refused(_) => "refused",
        StoreError::UnknownStore(_) | StoreError::Backend(BackendError::NoBucket(_)) => "unknown_store",
        StoreError::Backend(BackendError::NoObject(_)) => "not_found",
        StoreError::Backend(BackendError::Unavailable(_)) => "unavailable",
        StoreError::BadName(_) | StoreError::Backend(BackendError::BadKey(_)) => "invalid_path",
        _ => "store_error",
    };
    BrowseError::new(code, e.to_string())
}

/// The dashboard acts for people only: a browse principal is `member:<id>`.
fn who(s: &str) -> R<Principal> {
    let p = Principal::parse(s).map_err(|e| invalid(format!("principal: {e}")))?;
    if p.kind != PrincipalKind::Member {
        return Err(invalid("principal must be member:<id>"));
    }
    Ok(p)
}

fn store_name(s: &str) -> R<StoreName> {
    StoreName::parse(s).map_err(|e| invalid(format!("store: {e}")))
}

/// Policy says no: refuse, and put the refusal in the store's activity log as the principal.
pub(crate) fn deny(store: &BrowseStore, policy: &Policy, p: &Principal, name: &StoreName, asked: &str) -> BrowseError {
    // Reason first: the activity log keeps only the start of an outcome.
    let why = format!("store-browse.json: {p} may not browse {asked:?} in {name}");
    store.record_refusal(p, name, asked, why.clone());
    BrowseError { code: "prefix_denied", message: why, roots: Some(policy.roots(p, name)) }
}

/// Refuse a backend whose head and list read object bytes (the local file backend), before
/// anything is read: there one remote `ls` would read every byte under the prefix.
pub(crate) fn cheap_backend(store: &BrowseStore) -> R<()> {
    if store.cheap_metadata() {
        return Ok(());
    }
    Err(BrowseError::new(
        "unsupported",
        "this daemon's object store is the local file backend, where listing or describing an object reads its bytes; dashboard browsing needs RustFS (WEFTOS_STORE_RUSTFS_ENV)",
    ))
}

pub(crate) fn json_len(v: &Value) -> usize {
    serde_json::to_string(v).map_or(usize::MAX, |s| s.len())
}

/// `store.browse.ls`, with the registry-signing settings read from the environment (the daemon).
pub fn ls(store: &BrowseStore, policy: &Policy, p: &LsPayload) -> R<Value> {
    ls_with(store, policy, &wt::env_sign, p)
}

/// [`ls`] with the registry-signing settings given by `sign`, so a test can fix them.
pub fn ls_with(store: &BrowseStore, policy: &Policy, sign: wt::SignSrc<'_>, p: &LsPayload) -> R<Value> {
    let principal = who(&p.principal)?;
    let Some(store_arg) = &p.store else {
        // The stores this principal has rules for. Reads nothing from a store.
        if p.prefix.is_some() || p.after.is_some() {
            return Err(invalid("prefix and after need a store"));
        }
        let mut stores = Vec::new();
        let mut truncated = false;
        for (s, roots) in policy.stores_for(&principal) {
            let e = json!({"store": s.to_string(), "roots": roots, "present": store.has_store(&s)});
            if json_len(&json!({"stores": stores})) + json_len(&e) + 200 > RESULT_BUDGET {
                truncated = true;
                break;
            }
            stores.push(e);
        }
        return Ok(json!({"principal": principal.to_string(), "stores": stores, "truncated": truncated}));
    };
    let name = store_name(store_arg)?;
    let prefix = p.prefix.clone().unwrap_or_default();
    path::prefix(&prefix).map_err(|e| BrowseError::new("invalid_path", e))?;
    if let Some(a) = &p.after {
        path::cursor(a).map_err(|e| BrowseError::new("invalid_path", e))?;
        if !a.starts_with(prefix.as_str()) {
            return Err(BrowseError::new("invalid_path", "after must lie under prefix"));
        }
    }
    let limit = match p.limit {
        Some(0) => return Err(invalid("limit must be at least 1")),
        Some(n) => n.min(MAX_LIMIT),
        None => DEFAULT_LIMIT,
    };
    if p.worktrees {
        if prefix.is_empty() && matches!(name, StoreName::Project { .. }) {
            return wt::ls_registry(store, policy, sign, &principal, &name, p.after.as_deref(), limit);
        }
        return Err(invalid("worktrees lists a project store's worktrees: no prefix"));
    }
    if matches!(name, StoreName::Worktree { .. }) {
        // A worktree store is only ever read through the follower library (WO-069), never raw.
        return wt::ls_tree(&wt::Ctx { store, policy, sign, who: &principal, name: &name }, &prefix, p.after.as_deref(), limit);
    }
    if !policy.allows(&principal, &name, &prefix) {
        return Err(deny(store, policy, &principal, &name, &prefix));
    }
    cheap_backend(store)?;
    store.note(ACTOR, LS_KIND, &principal, &name, &prefix);
    let mut objs = store.list(&principal, &name, &prefix).map_err(from_store)?;
    objs.sort_by(|a, b| a.key.cmp(&b.key));

    let (mut objects, mut folders) = (Vec::<Value>::new(), Vec::<String>::new());
    let (mut used, mut hidden, mut truncated, mut last) = (400 + prefix.len() + store_arg.len(), 0usize, false, None::<String>);
    for m in objs {
        // The backend answered for this prefix; check again so nothing outside a root leaks.
        if !m.key.starts_with(prefix.as_str()) || !policy.allows(&principal, &name, &m.key) {
            continue;
        }
        let rest = &m.key[prefix.len()..];
        let entry_name = match (p.folders, rest.find('/')) {
            (true, Some(i)) => format!("{prefix}{}", &rest[..=i]),
            _ => m.key.clone(),
        };
        if p.after.as_deref().is_some_and(|a| entry_name.as_str() <= a) {
            continue;
        }
        let is_folder = entry_name.ends_with('/');
        if is_folder && folders.last() == Some(&entry_name) {
            continue;
        }
        let e = if is_folder { json!(entry_name) } else { json!({"name": m.key, "size": m.size, "etag": m.etag}) };
        // A name the dashboard's result filter would refuse is withheld, not posted.
        if path::trips_dashboard_filter(&serde_json::to_string(&e).unwrap_or_default()) {
            hidden += 1;
            continue;
        }
        let n = json_len(&e) + 1;
        if objects.len() + folders.len() >= limit || used + n > RESULT_BUDGET {
            truncated = true;
            break;
        }
        used += n;
        last = Some(entry_name.clone());
        if is_folder { folders.push(entry_name) } else { objects.push(e) }
    }
    let next_after = if truncated { last } else { None };
    Ok(json!({
        "principal": principal.to_string(), "store": name.to_string(), "prefix": prefix,
        "objects": objects, "folders": folders, "hidden": hidden,
        "truncated": truncated, "next_after": next_after,
    }))
}

/// Printable text: valid UTF-8 with no control character but tab, newline and carriage return.
pub(crate) fn printable(b: &[u8]) -> Option<&str> {
    let s = std::str::from_utf8(b).ok()?;
    s.chars().all(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r')).then_some(s)
}

/// `[start, end)` of `data` from `offset`, at most `len` bytes, moved onto UTF-8 boundaries when
/// the bytes there are UTF-8 (a start inside a character moves forward, an end inside one back).
pub(crate) fn window(data: &[u8], offset: usize, len: usize) -> (usize, usize) {
    let mut start = offset.min(data.len());
    for _ in 0..3 {
        if start < data.len() && (data[start] & 0xC0) == 0x80 {
            start += 1;
        }
    }
    let mut end = start.saturating_add(len).min(data.len());
    if let Err(e) = std::str::from_utf8(&data[start..end])
        && e.error_len().is_none()
        && e.valid_up_to() > 0
    {
        end = start + e.valid_up_to();
    }
    (start, end)
}

/// `store.browse.get`, with the registry-signing settings read from the environment (the daemon).
pub fn get(store: &BrowseStore, policy: &Policy, p: &GetPayload) -> R<Value> {
    get_with(store, policy, &wt::env_sign, p)
}

/// [`get`] with the registry-signing settings given by `sign`.
pub fn get_with(store: &BrowseStore, policy: &Policy, sign: wt::SignSrc<'_>, p: &GetPayload) -> R<Value> {
    let principal = who(&p.principal)?;
    let name = store_name(&p.store)?;
    path::object(&p.object).map_err(|e| BrowseError::new("invalid_path", e))?;
    let length = match p.length {
        Some(0) => return Err(invalid("length must be at least 1")),
        Some(n) => n.min(MAX_LENGTH),
        None => DEFAULT_LENGTH,
    };
    if matches!(name, StoreName::Worktree { .. }) {
        return wt::get_tree(&wt::Ctx { store, policy, sign, who: &principal, name: &name }, &p.object, p.offset.unwrap_or(0), length);
    }
    if !policy.allows(&principal, &name, &p.object) {
        return Err(deny(store, policy, &principal, &name, &p.object));
    }
    cheap_backend(store)?;
    store.note(ACTOR, GET_KIND, &principal, &name, &p.object);
    let meta = store.head(&principal, &name, &p.object).map_err(from_store)?;
    let offset = p.offset.unwrap_or(0);
    let base = json!({"principal": principal.to_string(), "store": name.to_string(), "object": p.object, "withheld": false});
    let described = |size: u64, etag: &str| {
        let mut v = base.clone();
        v["size"] = json!(size);
        v["etag"] = json!(etag);
        v["too_large"] = json!(true);
        v["binary"] = Value::Null;
        v["content"] = Value::Null;
        v["ceiling"] = json!(FETCH_CEILING);
        v
    };
    if meta.size > FETCH_CEILING {
        return Ok(described(meta.size, &meta.etag));
    }
    if offset > meta.size {
        return Err(invalid(format!("offset {offset} is past the end ({} bytes)", meta.size)));
    }
    let data = store.get(&principal, &name, &p.object).map_err(from_store)?;
    let etag = weftos_store::backend::etag_of(&data);
    if data.len() as u64 > FETCH_CEILING {
        return Ok(described(data.len() as u64, &etag));
    }
    let mut len = length as usize;
    loop {
        let (start, end) = window(&data, offset.min(data.len() as u64) as usize, len);
        let slice = &data[start..end];
        let mut v = base.clone();
        v["size"] = json!(data.len());
        v["etag"] = json!(etag);
        v["offset"] = json!(start);
        v["length"] = json!(end - start);
        v["eof"] = json!(end == data.len());
        v["too_large"] = json!(false);
        match printable(slice) {
            Some(text) => {
                v["binary"] = json!(false);
                v["encoding"] = json!("utf-8");
                v["content"] = json!(text);
                // Text the dashboard's filter would refuse (credential-shaped, like `"api_key": …`)
                // is withheld: metadata only. It is never re-encoded to get past the filter.
                if path::trips_dashboard_filter(&v.to_string()) {
                    v["encoding"] = Value::Null;
                    v["content"] = Value::Null;
                    v["withheld"] = json!(true);
                    v["withheld_reason"] = json!(WITHHELD_FILTER);
                }
            }
            None => {
                v["binary"] = json!(true);
                v["encoding"] = Value::Null;
                v["content"] = Value::Null;
            }
        }
        if json_len(&v) <= RESULT_BUDGET || len <= 1 {
            // Only the object name can still trip the filter here; never post that.
            if path::trips_dashboard_filter(&v.to_string()) {
                return Err(BrowseError::new("invalid_path", "the object name would not pass the dashboard's result filter"));
            }
            return Ok(v);
        }
        len /= 2;
    }
}

/// Where a handler finds the store and the policy.
#[derive(Clone)]
pub struct BrowseEnv {
    pub store: BrowseStore,
    /// The daemon's runtime dir, which holds `store-browse.json`.
    pub dir: PathBuf,
}

impl BrowseEnv {
    /// The daemon's store service and runtime dir, when both are up.
    pub fn from_process() -> Option<Self> {
        let store = BrowseStore::from_process()?;
        #[cfg(all(feature = "placement", unix))]
        let dir = crate::workload_place_rpc::runtime_dir();
        #[cfg(not(all(feature = "placement", unix)))]
        let dir: Option<PathBuf> = None;
        Some(Self { store, dir: dir? })
    }
}

/// Run one browse action. `kind` must be one of [`KINDS`]; anything else is refused.
pub fn run(env: &BrowseEnv, kind: &str, payload: &Value) -> R<Value> {
    let policy = Policy::load(&env.dir).map_err(|e| BrowseError::new("policy_error", e))?;
    match kind {
        LS_KIND => {
            let p: LsPayload = serde_json::from_value(payload.clone()).map_err(|e| invalid(e.to_string()))?;
            ls(&env.store, &policy, &p)
        }
        GET_KIND => {
            let p: GetPayload = serde_json::from_value(payload.clone()).map_err(|e| invalid(e.to_string()))?;
            get(&env.store, &policy, &p)
        }
        other => Err(invalid(format!("{other:?} is not a browse action"))),
    }
}

/// The action result for a refusal. The payload is never echoed.
pub fn failed(e: &BrowseError, kind: &str) -> ActionOutcome {
    let mut o = ActionOutcome::failed(e.message.clone(), kind);
    o.result["code"] = json!(e.code);
    if let Some(r) = &e.roots {
        o.result["roots"] = json!(r);
    }
    if path::trips_dashboard_filter(&o.result.to_string()) || json_len(&o.result) > RESULT_BUDGET {
        o.result = json!({"error": "refused (detail withheld: it would not pass the dashboard's result filter)", "code": e.code, "kind": kind});
    }
    o
}

/// Answers one browse kind.
pub struct BrowseHandler {
    kind: &'static str,
    /// Tests inject one; otherwise resolved from the daemon when an action arrives.
    env: Option<BrowseEnv>,
}

impl BrowseHandler {
    pub fn new(kind: &'static str, env: BrowseEnv) -> Self {
        Self { kind, env: Some(env) }
    }
    pub fn from_process(kind: &'static str) -> Self {
        Self { kind, env: None }
    }
}

#[async_trait]
impl ActionHandler for BrowseHandler {
    fn kind(&self) -> &str {
        self.kind
    }

    async fn handle(&self, action: &Action) -> ActionOutcome {
        let Some(env) = self.env.clone().or_else(BrowseEnv::from_process) else {
            return failed(&BrowseError::new("unavailable", "the object store or the runtime dir is not up on this daemon"), &action.kind);
        };
        let (kind, payload) = (action.kind.clone(), action.payload.clone());
        match tokio::task::spawn_blocking(move || run(&env, &kind, &payload)).await {
            Ok(Ok(v)) => ActionOutcome { status: "succeeded", result: v },
            Ok(Err(e)) => failed(&e, &action.kind),
            Err(e) => failed(&BrowseError::new("store_error", format!("browse task failed: {e}")), &action.kind),
        }
    }
}

#[cfg(test)]
#[path = "store_browse_tests.rs"]
mod tests;

#[cfg(all(test, unix))] // fixtures use unix permissions and sockets
#[path = "store_browse_action_tests.rs"]
mod action_tests;

#[cfg(test)]
#[path = "store_browse_fix_tests.rs"]
mod fix_tests;

#[cfg(test)]
#[path = "store_browse_wt_tests.rs"]
mod wt_tests;

#[cfg(test)]
#[path = "store_browse_wt_seam_tests.rs"]
mod wt_seam_tests;
