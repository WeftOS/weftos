//! The only view of the object store the browse actions get (WO-067).
//!
//! [`crate::store_browse`] never names `StoreService`: it holds a [`BrowseStore`], whose service
//! field is private and whose methods are reads made as one principal through the store's governed
//! path (`list`, `head`, `get`: grant table, suspension, archive state, activity log), plus the two
//! records a browse leaves (a chain line, a refusal in the activity log). There is no write, admin,
//! operator-listing or raw-backend method here, and a static test fails if one is added or if the
//! browse module names the service type, so a write would need this file changed on purpose.

use std::sync::Arc;

use weftos_store::service::Caller;
use weftos_store::{ObjectMeta, Outcome, Principal, StoreError, StoreName, StoreService};

/// Read-only, principal-scoped access to the daemon's store service.
#[derive(Clone)]
pub struct BrowseStore {
    svc: Arc<StoreService>,
}

impl BrowseStore {
    pub fn new(svc: Arc<StoreService>) -> Self {
        Self { svc }
    }

    /// The daemon's store service, when it runs one.
    pub fn from_process() -> Option<Self> {
        crate::store_rt::global().map(Self::new)
    }

    /// Whether the backend describes and lists without reading object bytes (false on the local
    /// file backend, where one listing reads every byte under the prefix).
    pub fn cheap_metadata(&self) -> bool {
        self.svc.cheap_metadata()
    }

    /// Whether this daemon holds `name` (its own state; no backend call).
    pub fn has_store(&self, name: &StoreName) -> bool {
        self.svc.has_store(name)
    }

    /// ListObjects as `who`.
    pub fn list(&self, who: &Principal, name: &StoreName, prefix: &str) -> Result<Vec<ObjectMeta>, StoreError> {
        self.svc.list(&Caller::local(who.clone()), name, prefix)
    }

    /// HeadObject as `who`.
    pub fn head(&self, who: &Principal, name: &StoreName, object: &str) -> Result<ObjectMeta, StoreError> {
        self.svc.head(&Caller::local(who.clone()), name, object)
    }

    /// GetObject as `who`.
    pub fn get(&self, who: &Principal, name: &StoreName, object: &str) -> Result<Vec<u8>, StoreError> {
        self.svc.get(&Caller::local(who.clone()), name, object)
    }

    /// The `store.as` chain line: `actor` asked for `verb` as `who`.
    pub fn note(&self, actor: &str, verb: &str, who: &Principal, name: &StoreName, what: &str) {
        self.svc.note_operator(actor, verb, who, name, what);
    }

    /// A policy refusal in the store's activity log, as op `Browse` under `who`.
    pub fn record_refusal(&self, who: &Principal, name: &StoreName, asked: &str, why: String) {
        self.svc.record_act(&who.to_string(), name, "Browse", Some(asked), 0, Outcome::Refused(why), None);
    }
}
