//! The embedding role of the router (PG-33, PG-34, IR-9, IR-11, IR-13) and a deterministic
//! test embedder.
//!
//! The router, not the index, owns every embedding call: it picks the entry (on-mesh first;
//! the hosted fallback only for a bot whose owner turned it on through an authenticated
//! session), and writes the IR-11 usage records on the bot's chain journal (the attempt-open
//! append before dispatch, holding the bindings, and the closing append).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bot_journal::{BotStore, Change, Faults, Provenance, UsageBinding};
use sha2::{Digest, Sha256};

use crate::Error;
use crate::pointer::{Locality, ModelKey, Pointer, normalise};

/// One embedding entry of the role list.
pub trait Embedder: Send {
    /// The model this entry embeds with.
    fn model(&self) -> ModelKey;
    /// The provider name (recorded on the usage record).
    fn provider(&self) -> String;
    /// Whether the entry can serve a call now.
    fn available(&self) -> bool;
    /// Embeds each input. The inputs exist only for this call (PG-11).
    ///
    /// # Errors
    ///
    /// [`Error::EmbeddingUnavailable`] when the entry cannot serve.
    fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>, Error>;
}

/// A deterministic local embedder for tests: hashed bag of words, unit length. Cloning shares
/// its availability switch and its capture of every input it was given (the byte scans of
/// CT-31 and CT-51 read the capture).
#[derive(Debug, Clone)]
pub struct FakeEmbedder {
    model: ModelKey,
    provider: String,
    up: Arc<AtomicBool>,
    captured: Arc<Mutex<Vec<String>>>,
}

impl FakeEmbedder {
    /// An available embedder of `model` from `provider`.
    #[must_use]
    pub fn new(model: ModelKey, provider: &str) -> Self {
        Self {
            model,
            provider: provider.to_owned(),
            up: Arc::new(AtomicBool::new(true)),
            captured: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// An on-mesh model `id@version` of dimension 64.
    #[must_use]
    pub fn on_mesh(id: &str, version: &str) -> Self {
        Self::new(
            ModelKey {
                id: id.into(),
                version: version.into(),
                dim: 64,
                locality: Locality::OnMesh,
            },
            "mesh",
        )
    }

    /// A hosted model `id@version` of dimension 64.
    #[must_use]
    pub fn hosted(id: &str, version: &str) -> Self {
        Self::new(
            ModelKey {
                id: id.into(),
                version: version.into(),
                dim: 64,
                locality: Locality::Hosted,
            },
            "hosted-provider",
        )
    }

    /// Makes the entry (un)available.
    pub fn set_up(&self, up: bool) {
        self.up.store(up, Ordering::SeqCst);
    }

    /// Every input given so far.
    #[must_use]
    pub fn captured(&self) -> Vec<String> {
        self.captured.lock().expect("capture lock poisoned").clone()
    }

    /// The vector of `text` under this model (also used by tests to build queries).
    #[must_use]
    pub fn vector(&self, text: &str) -> Vec<f32> {
        let mut v = vec![0.0f32; self.model.dim];
        for w in text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
        {
            let h = Sha256::digest(format!("{}:{}", self.model.tag(), w.to_lowercase()));
            let b = usize::from(h[0]) << 8 | usize::from(h[1]);
            v[b % self.model.dim] += 1.0;
        }
        normalise(v)
    }
}

impl Embedder for FakeEmbedder {
    fn model(&self) -> ModelKey {
        self.model.clone()
    }

    fn provider(&self) -> String {
        self.provider.clone()
    }

    fn available(&self) -> bool {
        self.up.load(Ordering::SeqCst)
    }

    fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>, Error> {
        if !self.available() {
            return Err(Error::EmbeddingUnavailable(self.model.tag()));
        }
        self.captured
            .lock()
            .expect("capture lock poisoned")
            .extend(inputs.iter().cloned());
        Ok(inputs.iter().map(|t| self.vector(t)).collect())
    }
}

/// An owner session as the router sees it (IR-13: only an authenticated owner session may
/// clear the on-mesh requirement).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Session {
    /// An authenticated owner session.
    Authenticated {
        /// Session id (recorded on the journal).
        id: String,
    },
    /// Anything else.
    Unauthenticated,
}

/// The fallback switch of one bot's embedding role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    /// The hosted fallback may serve when no on-mesh entry can.
    On,
    /// No embedding text leaves the mesh.
    Off,
}

/// What a query embedding may use (PG-33 query rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryGuard {
    /// The redactor ran and succeeded for this query, in an untainted conversation.
    Clear,
    /// The redactor did not run or failed, or the conversation is tainted (PG-13): the
    /// fallback is never used.
    MeshOnly,
}

/// The router's embedding role for one owner's bots.
pub struct EmbedRouter {
    on_mesh: Vec<Box<dyn Embedder>>,
    fallback: Option<Box<dyn Embedder>>,
    faults: Faults,
    notices: Vec<String>,
    outcomes: Vec<String>,
}

impl std::fmt::Debug for EmbedRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmbedRouter")
            .field("on_mesh", &self.on_mesh.len())
            .field("fallback", &self.fallback.is_some())
            .finish_non_exhaustive()
    }
}

const ROLE: &str = "embedding";

impl EmbedRouter {
    /// A router with the on-mesh entries in order and an optional hosted fallback listed after
    /// them (IR-9 step 6 order).
    #[must_use]
    pub fn new(
        on_mesh: Vec<Box<dyn Embedder>>,
        fallback: Option<Box<dyn Embedder>>,
        faults: Faults,
    ) -> Self {
        Self {
            on_mesh,
            fallback,
            faults,
            notices: Vec::new(),
            outcomes: Vec::new(),
        }
    }

    /// Owner notices sent by this router: one locality notice per outage, decided from the
    /// journal ([`EmbedRouter::outage_open`]), so a restart inside an outage sends none.
    #[must_use]
    pub fn notices(&self) -> &[String] {
        &self.notices
    }

    /// Router outcomes (`locality-unavailable:<bot>` and the like).
    #[must_use]
    pub fn outcomes(&self) -> &[String] {
        &self.outcomes
    }

    /// Whether `store`'s owner has the fallback on for this bot: the latest locality record of
    /// the embedding role on its chain journal (PG-33). Off by default.
    #[must_use]
    pub fn fallback_state(store: &BotStore) -> Fallback {
        store
            .commits()
            .rev()
            .find_map(|c| match c.change {
                Change::Locality {
                    role, fallback_on, ..
                } if role == ROLE => Some(if *fallback_on {
                    Fallback::On
                } else {
                    Fallback::Off
                }),
                _ => None,
            })
            .unwrap_or(Fallback::Off)
    }

    /// The owner turns the fallback on or off for one bot (IR-13 clearing, scoped to this
    /// bot's embedding role). Recorded on that bot's chain journal.
    ///
    /// # Errors
    ///
    /// [`Error::Unauthenticated`] without an authenticated owner session (nothing changes);
    /// a journal error.
    pub fn set_fallback(
        &mut self,
        store: &mut BotStore,
        session: &Session,
        to: Fallback,
    ) -> Result<(), Error> {
        let Session::Authenticated { id } = session else {
            return Err(Error::Unauthenticated);
        };
        store.append_system(Change::Locality {
            role: ROLE.into(),
            fallback_on: to == Fallback::On,
            session: id.clone(),
            provenance: provenance("locality", id),
        })?;
        Ok(())
    }

    /// The model of the first available on-mesh entry.
    #[must_use]
    pub fn on_mesh_model(&self) -> Option<ModelKey> {
        self.on_mesh
            .iter()
            .find(|e| e.available())
            .map(|e| e.model())
    }

    /// Every model whose stores and generations this bot may serve now (PG-6): each listed
    /// on-mesh model, and the fallback model while the bot's opt-in is on.
    #[must_use]
    pub fn servable_models(&self, store: &BotStore) -> Vec<ModelKey> {
        let mut out: Vec<ModelKey> = self.on_mesh.iter().map(|e| e.model()).collect();
        if let Some(f) = &self.fallback
            && Self::fallback_state(store) == Fallback::On
        {
            out.push(f.model());
        }
        out
    }

    /// Whether a locality outage of the embedding role is open on `store`'s journal: the
    /// latest locality-unavailable or locality-served record is the unavailable one (Q12).
    #[must_use]
    pub fn outage_open(store: &BotStore) -> bool {
        store.locality_outage_open(ROLE)
    }

    fn pick(&mut self, store: &mut BotStore, guard: QueryGuard) -> Result<usize, Error> {
        if let Some(i) = self.on_mesh.iter().position(|e| e.available()) {
            return Ok(i);
        }
        if guard == QueryGuard::Clear
            && Self::fallback_state(store) == Fallback::On
            && self.fallback.as_ref().is_some_and(|f| f.available())
        {
            return Ok(usize::MAX);
        }
        let bot = store.bot().to_owned();
        self.outcomes.push(format!("locality-unavailable:{bot}"));
        // One record and one notice per outage, decided from the journal (Q12): a restart
        // inside the outage finds the record and stays quiet.
        if !Self::outage_open(store) {
            store.append_system(Change::LocalityUnavailable {
                bot: bot.clone(),
                role: ROLE.into(),
                provenance: provenance("locality", &bot),
            })?;
            self.notices.push(format!(
                "embedding for {bot} is paused: no on-mesh model can serve and the fallback is off"
            ));
        }
        Err(Error::EmbeddingUnavailable(bot))
    }

    /// [`Self::served`] after a good embedding: a journal failure while recording that the
    /// outage ended must not throw the embedding away. The outage then stays open in the
    /// journal and the next successful embed records the end again; a crash point still
    /// propagates.
    fn served_best_effort(&mut self, store: &mut BotStore, i: usize) -> Result<(), Error> {
        match Self::served(store, i) {
            Err(e @ Error::Crashed(_)) => Err(e),
            Err(e) => {
                self.outcomes
                    .push(format!("locality-served-record-failed:{e}"));
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }

    /// Ends an open outage once an on-mesh entry served (re-arms the notice, Q12).
    fn served(store: &mut BotStore, i: usize) -> Result<(), Error> {
        if i != usize::MAX && Self::outage_open(store) {
            let bot = store.bot().to_owned();
            store.append_system(Change::LocalityServed {
                bot: bot.clone(),
                role: ROLE.into(),
                provenance: provenance("locality", &bot),
            })?;
        }
        Ok(())
    }

    fn entry(&self, i: usize) -> Option<&dyn Embedder> {
        if i == usize::MAX {
            self.fallback.as_deref()
        } else {
            self.on_mesh.get(i).map(AsRef::as_ref)
        }
    }

    /// Embeds admitted chunks (PG-11 inputs) for `store`'s bot, with the IR-11 usage records.
    /// Crash point: `embed.after_dispatch` (after the call, before the closing append).
    ///
    /// # Errors
    ///
    /// [`Error::EmbeddingUnavailable`], a crash or a journal error.
    pub fn embed_chunks(
        &mut self,
        store: &mut BotStore,
        chunks: &[(Pointer, String)],
    ) -> Result<(ModelKey, Vec<Vec<f32>>), Error> {
        let i = self.pick(store, QueryGuard::Clear)?;
        let bindings = chunks
            .iter()
            .map(|(p, _)| UsageBinding::Chunk {
                entry_id: p.entry_id.clone(),
                revision: p.revision,
                field: p.field.clone(),
                offset: p.offset,
                len: p.len,
                entry_digest: p.entry_digest.clone(),
            })
            .collect();
        let inputs: Vec<String> = chunks.iter().map(|(_, t)| t.clone()).collect();
        let v = self.attempt(store, i, bindings, &inputs)?;
        self.served_best_effort(store, i)?;
        let model = self
            .entry(i)
            .map(|e| e.model())
            .ok_or_else(|| Error::EmbeddingUnavailable("entry vanished".into()))?;
        Ok((model, v))
    }

    /// Embeds one recall query (already redacted by the caller when `guard` is `Clear`).
    ///
    /// # Errors
    ///
    /// [`Error::EmbeddingUnavailable`], a crash or a journal error.
    pub fn embed_query(
        &mut self,
        store: &mut BotStore,
        query: &str,
        guard: QueryGuard,
        op_id: &str,
        intent_digest: &str,
    ) -> Result<(ModelKey, Vec<f32>), Error> {
        let i = self.pick(store, guard)?;
        let bindings = vec![UsageBinding::Recall {
            op_id: op_id.into(),
            intent_digest: intent_digest.into(),
        }];
        let mut v = self.attempt(store, i, bindings, &[query.to_owned()])?;
        self.served_best_effort(store, i)?;
        let model = self
            .entry(i)
            .map(|e| e.model())
            .ok_or_else(|| Error::EmbeddingUnavailable("entry vanished".into()))?;
        let q = v
            .pop()
            .ok_or_else(|| Error::EmbeddingUnavailable("empty result".into()))?;
        Ok((model, q))
    }

    fn attempt(
        &mut self,
        store: &mut BotStore,
        i: usize,
        bindings: Vec<UsageBinding>,
        inputs: &[String],
    ) -> Result<Vec<Vec<f32>>, Error> {
        let (provider, model) = {
            let e = self
                .entry(i)
                .ok_or_else(|| Error::EmbeddingUnavailable("no entry".into()))?;
            (e.provider(), e.model())
        };
        let n = store
            .commits()
            .filter(|c| matches!(c.change, Change::Usage { phase, .. } if phase == "open"))
            .count();
        let attempt = format!("emb-{}-{}", store.bot(), n + 1);
        let usage =
            |phase: &str, outcome: Option<&str>, bindings: Vec<UsageBinding>| Change::Usage {
                attempt: attempt.clone(),
                phase: phase.into(),
                role: ROLE.into(),
                provider: provider.clone(),
                model: format!("{}@{}", model.id, model.version),
                outcome: outcome.map(str::to_owned),
                bindings,
                provenance: provenance("embedding", &attempt),
            };
        store.append_system(usage("open", None, bindings.clone()))?;
        let result = self
            .entry(i)
            .ok_or_else(|| Error::EmbeddingUnavailable("no entry".into()))?
            .embed(inputs);
        self.faults.hit("embed.after_dispatch")?;
        let outcome = if result.is_ok() { "ok" } else { "failed" };
        store.append_system(usage("close", Some(outcome), bindings))?;
        result.map(|vs| vs.into_iter().map(normalise).collect())
    }

    /// Closes every usage attempt left open by a crash as `interrupted` (run at start).
    ///
    /// # Errors
    ///
    /// A journal error.
    pub fn recover(store: &mut BotStore) -> Result<usize, Error> {
        let closed: BTreeSet<&str> = store
            .commits()
            .filter_map(|c| match c.change {
                Change::Usage { attempt, phase, .. } if phase == "close" => Some(attempt.as_str()),
                _ => None,
            })
            .collect();
        // Only the few attempts left open are copied; the journal is borrowed until they are.
        let interrupted: Vec<Change> = store
            .commits()
            .filter_map(|c| match c.change {
                Change::Usage {
                    attempt,
                    phase,
                    role,
                    provider,
                    model,
                    bindings,
                    provenance,
                    ..
                } if phase == "open" && !closed.contains(attempt.as_str()) => Some(Change::Usage {
                    attempt: attempt.clone(),
                    phase: "close".into(),
                    role: role.clone(),
                    provider: provider.clone(),
                    model: model.clone(),
                    outcome: Some("interrupted".into()),
                    bindings: bindings.clone(),
                    provenance: provenance.clone(),
                }),
                _ => None,
            })
            .collect();
        let n = interrupted.len();
        for change in interrupted {
            store.append_system(change)?;
        }
        Ok(n)
    }
}

fn provenance(kind: &str, id: &str) -> Provenance {
    Provenance {
        origin: "system".into(),
        job_kind: kind.into(),
        job_id: id.into(),
    }
}
