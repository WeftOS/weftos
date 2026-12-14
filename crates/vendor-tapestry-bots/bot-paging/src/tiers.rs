//! The two tiers behind the [`PagingIndex`] trait (PG-3 to PG-6, PG-9, PG-20, PG-35).
//!
//! Directory of one bot's index (outside the bot's journal directory, so no sync, export,
//! backup or copy of the bot's directory includes it, PG-15):
//!
//! - `live.ptr`: the single pointer file naming every live hot store and cold generation.
//!   Publishing is writing `live.ptr.tmp`, syncing it, renaming it over `live.ptr` and
//!   syncing the directory (PG-20; the preflight verified rename atomicity on the local
//!   filesystem only).
//! - `hot-<n>/`: an RVF store (`hot.rvf`), its pointer sidecar and its manifest. One per
//!   embedding model (PG-4, PG-35). Mutated in place; its manifest is rewritten after each
//!   change, so a torn change fails the checksum check at start and the store is rebuilt.
//! - `gen-<n>/`: an immutable DiskANN generation, its pointer sidecar, its manifest and a
//!   tombstone list (PG-5, PG-18).
//! - `tmp-<n>/`: a store or generation being built. Anything not named by `live.ptr` is
//!   deleted at start.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use ruvector_diskann::{DiskAnnConfig, DiskAnnIndex};
use rvf_runtime::options::DistanceMetric;
use rvf_runtime::{QueryOptions, RvfOptions, RvfStore};
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::pointer::{Chunker, METRIC, ModelKey, Pointer, sha256_hex};

/// DiskANN maximum degree (Section 7; other build parameters at crate defaults).
pub const MAX_DEGREE: usize = 64;

/// Which tier a file belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// The RVF hot store.
    Hot,
    /// A DiskANN cold generation.
    Cold,
}

/// The manifest of a store or generation (PG-6). No text, no value, no hash of a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Generation number.
    pub generation: u64,
    /// Tier.
    pub tier: Tier,
    /// Bot chain id.
    pub bot: String,
    /// Owner principal.
    pub principal: String,
    /// Journal sequence of the head it covers.
    pub head_seq: u64,
    /// Digest of that head record.
    pub head_digest: String,
    /// The one embedding model of every vector it holds.
    pub model: ModelKey,
    /// Metric.
    pub metric: String,
    /// Chunker version and configuration.
    pub chunker: Chunker,
    /// DiskANN maximum degree.
    pub max_degree: usize,
    /// Pointer count.
    pub pointers: usize,
    /// Vector count.
    pub vectors: usize,
    /// The writer's fencing token (PG-2).
    pub fencing_token: u64,
    /// Secret-registry revision it was built under.
    pub registry_revision: String,
    /// SHA-256 of each file it names.
    pub files: BTreeMap<String, String>,
}

/// What a manifest records about the journal and the writer when a file is written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Head {
    /// Head commit sequence.
    pub seq: u64,
    /// Head digest.
    pub digest: String,
    /// Registry revision.
    pub registry_revision: String,
}

/// The fixed context of one bot's index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierContext {
    /// Bot chain id.
    pub bot: String,
    /// Owner principal.
    pub principal: String,
    /// The current chunker.
    pub chunker: Chunker,
    /// The lease holder's fencing token.
    pub fencing_token: u64,
}

/// The live set the pointer file names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveSet {
    /// Highest fencing token that published.
    pub token: u64,
    /// Hot store directory per model tag.
    pub hot: BTreeMap<String, String>,
    /// Cold generation directories.
    pub cold: Vec<String>,
}

impl LiveSet {
    /// Every live directory name.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.hot.values().chain(self.cold.iter()).cloned().collect()
    }
}

/// One hit of a query: the pointer, a cosine similarity, and the file it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    /// The pointer.
    pub pointer: Pointer,
    /// Cosine similarity (higher is better), on one scale for both tiers.
    pub score: f32,
    /// The store or generation name.
    pub source: String,
    /// That file's model.
    pub model: ModelKey,
}

/// Health of the index (PG-3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    /// Every live file verified.
    Ok,
    /// Something was discarded or is missing; recall degrades until a rebuild (PG-23).
    Degraded(String),
}

/// The one interface the indexer, the runner and the compaction path use (PG-3). The RVF and
/// DiskANN crates are used only behind it.
pub trait PagingIndex {
    /// Admits (pointer, vector) pairs of `model` into that model's hot store.
    ///
    /// # Errors
    ///
    /// [`Error::ModelMismatch`] for a vector of another dimension, or a store error.
    fn admit(
        &mut self,
        model: &ModelKey,
        items: &[(Pointer, Vec<f32>)],
        head: &Head,
    ) -> Result<(), Error>;
    /// Retires pointers: RVF delete in the hot tier, a tombstone in each cold generation.
    ///
    /// # Errors
    ///
    /// A store error.
    fn retire(&mut self, pointers: &[Pointer]) -> Result<(), Error>;
    /// k-nearest query with a vector of `model`, against files of that model only (PG-8).
    ///
    /// # Errors
    ///
    /// A store error.
    fn query(&self, model: &ModelKey, vector: &[f32], k: usize) -> Result<Vec<Hit>, Error>;
    /// Builds a cold generation of `model` from a pointer set, publishes it and retires the
    /// `replaces` generations in the same swap (PG-5, PG-20). Returns its name.
    ///
    /// # Errors
    ///
    /// A build, verify or publish error; nothing is published on error.
    fn build_cold(
        &mut self,
        model: &ModelKey,
        items: &[(Pointer, Vec<f32>)],
        replaces: &[String],
        head: &Head,
    ) -> Result<String, Error>;
    /// Purges the hot store of `model`: retired vectors are physically removed (RVF
    /// compaction, verified by the preflight).
    ///
    /// # Errors
    ///
    /// A store error.
    fn purge_hot(&mut self, model: &ModelKey, head: &Head) -> Result<(), Error>;
    /// Drops a live store or generation outright (PG-19 bound, unservable model).
    ///
    /// # Errors
    ///
    /// A publish error.
    fn drop_file(&mut self, name: &str) -> Result<(), Error>;
    /// Drops everything (the start of a full rebuild, PG-22).
    ///
    /// # Errors
    ///
    /// A publish error.
    fn reset(&mut self) -> Result<(), Error>;
    /// Health.
    fn health(&self) -> Health;
}

/// The RVF + DiskANN implementation of [`PagingIndex`].
#[derive(Debug)]
pub struct TieredIndex {
    root: PathBuf,
    ctx: TierContext,
    live: LiveSet,
    faults: bot_journal::Faults,
    health: Health,
}

fn sync_dir(dir: &Path) -> Result<(), Error> {
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    if let Some(parent) = path.parent() {
        sync_dir(parent)?;
    }
    Ok(())
}

/// Files a manifest checksums: everything in the directory except the manifest itself and
/// the tombstone list.
fn checksums(dir: &Path) -> Result<BTreeMap<String, String>, Error> {
    let mut out = BTreeMap::new();
    for e in fs::read_dir(dir)? {
        let p = e?.path();
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        if p.is_file() && name != "manifest.json" && name != "tombstones.json" {
            if name.ends_with(".tmp") {
                continue;
            }
            out.insert(name, sha256_hex(&fs::read(&p)?));
        }
    }
    Ok(out)
}

fn read_json<T: for<'de> Deserialize<'de>>(p: &Path) -> Result<T, Error> {
    Ok(serde_json::from_slice(&fs::read(p)?)?)
}

/// Converts a tier's distance to cosine similarity for unit vectors.
fn hot_similarity(distance: f32) -> f32 {
    1.0 - distance
}

fn cold_similarity(distance: f32) -> f32 {
    1.0 - distance / 2.0
}

impl TieredIndex {
    /// Opens the index at `root` without verifying it (see [`TieredIndex::verify`]).
    ///
    /// # Errors
    ///
    /// I/O or a malformed pointer file (treated by the caller as a corrupt index).
    pub fn open(root: &Path, ctx: TierContext, faults: bot_journal::Faults) -> Result<Self, Error> {
        fs::create_dir_all(root)?;
        let p = root.join("live.ptr");
        let live = if p.exists() {
            read_json(&p)?
        } else {
            LiveSet::default()
        };
        Ok(Self {
            root: root.to_owned(),
            ctx,
            live,
            faults,
            health: Health::Ok,
        })
    }

    /// The live set.
    #[must_use]
    pub fn live(&self) -> &LiveSet {
        &self.live
    }

    /// The index directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The manifest of a live file.
    ///
    /// # Errors
    ///
    /// I/O or parse error.
    pub fn manifest(&self, name: &str) -> Result<Manifest, Error> {
        read_json(&self.root.join(name).join("manifest.json"))
    }

    /// The pointers a live file holds (tombstoned ones excluded).
    ///
    /// # Errors
    ///
    /// I/O or parse error.
    pub fn pointers(&self, name: &str) -> Result<Vec<Pointer>, Error> {
        let dir = self.root.join(name);
        let all: Vec<Pointer> = read_json(&dir.join("pointers.json"))?;
        let dead = self.tombstones(name)?;
        Ok(all
            .into_iter()
            .filter(|p| !dead.contains(&p.id()))
            .collect())
    }

    fn tombstones(&self, name: &str) -> Result<BTreeSet<u64>, Error> {
        let p = self.root.join(name).join("tombstones.json");
        Ok(if p.exists() {
            read_json(&p)?
        } else {
            BTreeSet::new()
        })
    }

    /// Every pointer of every live file, with the file's name and model.
    ///
    /// # Errors
    ///
    /// I/O or parse error.
    pub fn all_pointers(&self) -> Result<Vec<(String, ModelKey, Pointer)>, Error> {
        let mut out = Vec::new();
        for name in self.live.names() {
            let m = self.manifest(&name)?;
            for p in self.pointers(&name)? {
                out.push((name.clone(), m.model.clone(), p));
            }
        }
        Ok(out)
    }

    fn publish(&mut self, live: LiveSet) -> Result<(), Error> {
        let bytes = serde_json::to_vec_pretty(&live)?;
        write_synced(&self.root.join("live.ptr"), &bytes)?;
        self.live = live;
        Ok(())
    }

    fn next_number(&self) -> Result<u64, Error> {
        let mut max = 0;
        for e in fs::read_dir(&self.root)? {
            let name = e?.file_name().to_string_lossy().into_owned();
            if let Some(n) = name.rsplit('-').next().and_then(|n| n.parse::<u64>().ok()) {
                max = max.max(n);
            }
        }
        Ok(max + 1)
    }

    fn manifest_for(
        &self,
        dir: &Path,
        n: u64,
        tier: Tier,
        model: &ModelKey,
        count: usize,
        head: &Head,
    ) -> Result<Manifest, Error> {
        Ok(Manifest {
            generation: n,
            tier,
            bot: self.ctx.bot.clone(),
            principal: self.ctx.principal.clone(),
            head_seq: head.seq,
            head_digest: head.digest.clone(),
            model: model.clone(),
            metric: METRIC.into(),
            chunker: self.ctx.chunker.clone(),
            max_degree: MAX_DEGREE,
            pointers: count,
            vectors: count,
            fencing_token: self.ctx.fencing_token,
            registry_revision: head.registry_revision.clone(),
            files: checksums(dir)?,
        })
    }

    /// Checks one live file (PG-6): checksums, token, model servable, chunker, head on chain.
    /// Returns the reason it fails.
    fn check(
        &self,
        name: &str,
        servable: &[ModelKey],
        max_token: u64,
        on_chain: &dyn Fn(u64, &str) -> bool,
    ) -> Option<String> {
        let dir = self.root.join(name);
        let Ok(m) = self.manifest(name) else {
            return Some("manifest unreadable".into());
        };
        match checksums(&dir) {
            Ok(files) if files == m.files => {}
            _ => return Some("checksum".into()),
        }
        if m.fencing_token < max_token {
            return Some("stale token".into());
        }
        if !servable.iter().any(|s| s.same_model(&m.model)) {
            return Some("model not servable".into());
        }
        if m.chunker != self.ctx.chunker {
            return Some("chunker version".into());
        }
        if m.bot != self.ctx.bot || m.principal != self.ctx.principal {
            return Some("wrong chain".into());
        }
        if !on_chain(m.head_seq, &m.head_digest) {
            return Some("head off chain".into());
        }
        None
    }

    /// The start pass (PG-6, PG-20, PG-24): every live file is checked and a failing one is
    /// discarded; every directory or file the pointer file does not name is deleted. Returns
    /// the discarded names with reasons.
    ///
    /// # Errors
    ///
    /// I/O or a publish error.
    pub fn verify(
        &mut self,
        servable: &[ModelKey],
        max_token: u64,
        on_chain: &dyn Fn(u64, &str) -> bool,
    ) -> Result<Vec<(String, String)>, Error> {
        let mut discarded = Vec::new();
        let mut live = self.live.clone();
        for name in self.live.names() {
            if let Some(reason) = self.check(&name, servable, max_token, on_chain) {
                live.hot.retain(|_, v| *v != name);
                live.cold.retain(|v| *v != name);
                discarded.push((name, reason));
            }
        }
        live.token = live.token.max(self.ctx.fencing_token);
        if live != self.live {
            self.publish(live)?;
        }
        let keep: BTreeSet<String> = self.live.names().into_iter().collect();
        for e in fs::read_dir(&self.root)? {
            let p = e?.path();
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_owned();
            if name == "live.ptr" || name == "control.json" || keep.contains(&name) {
                continue;
            }
            if p.is_dir() {
                fs::remove_dir_all(&p)?;
            } else {
                fs::remove_file(&p)?;
            }
        }
        sync_dir(&self.root)?;
        self.health = if discarded.is_empty() {
            Health::Ok
        } else {
            Health::Degraded(format!("{} file(s) discarded", discarded.len()))
        };
        Ok(discarded)
    }

    /// Marks the index degraded (recall falls back to the scan, PG-23).
    pub fn set_health(&mut self, h: Health) {
        self.health = h;
    }

    /// Ingests into the named live store. A cold generation is immutable, and a vector of
    /// another model or dimension is refused (PG-35).
    ///
    /// # Errors
    ///
    /// [`Error::ModelMismatch`], [`Error::Cold`] or a store error.
    pub fn ingest_into(
        &mut self,
        name: &str,
        model: &ModelKey,
        items: &[(Pointer, Vec<f32>)],
        head: &Head,
    ) -> Result<(), Error> {
        let m = self.manifest(name)?;
        if !m.model.same_model(model) || items.iter().any(|(_, v)| v.len() != m.model.dim) {
            return Err(Error::ModelMismatch {
                store: m.model.tag(),
                vector: model.tag(),
            });
        }
        if m.tier == Tier::Cold {
            return Err(Error::Cold("a generation is immutable".into()));
        }
        let dir = self.root.join(name);
        let mut pointers: Vec<Pointer> = read_json(&dir.join("pointers.json"))?;
        let have: BTreeSet<u64> = pointers.iter().map(Pointer::id).collect();
        let fresh: Vec<&(Pointer, Vec<f32>)> = items
            .iter()
            .filter(|(p, _)| !have.contains(&p.id()))
            .collect();
        if fresh.is_empty() {
            return Ok(());
        }
        let mut store =
            RvfStore::open(&dir.join("hot.rvf")).map_err(|e| Error::Hot(format!("{e:?}")))?;
        let ids: Vec<u64> = fresh.iter().map(|(p, _)| p.id()).collect();
        let vecs: Vec<&[f32]> = fresh.iter().map(|(_, v)| v.as_slice()).collect();
        store
            .ingest_batch(&vecs, &ids, None)
            .map_err(|e| Error::Hot(format!("{e:?}")))?;
        store.close().map_err(|e| Error::Hot(format!("{e:?}")))?;
        self.faults.hit("hot.after_ingest")?;
        pointers.extend(fresh.iter().map(|(p, _)| p.clone()));
        write_synced(&dir.join("pointers.json"), &serde_json::to_vec(&pointers)?)?;
        let manifest =
            self.manifest_for(&dir, m.generation, Tier::Hot, model, pointers.len(), head)?;
        write_synced(
            &dir.join("manifest.json"),
            &serde_json::to_vec_pretty(&manifest)?,
        )?;
        Ok(())
    }

    /// Retires pointers from the hot stores only (RVF delete; the bytes go at the next
    /// [`PagingIndex::purge_hot`]). Used after a cold build took them over (PG-5).
    ///
    /// # Errors
    ///
    /// A store error.
    pub fn retire_hot(&mut self, pointers: &[Pointer]) -> Result<(), Error> {
        let ids: BTreeSet<u64> = pointers.iter().map(Pointer::id).collect();
        for name in self.live.hot.values().cloned().collect::<Vec<_>>() {
            let dir = self.root.join(&name);
            let mut ptrs: Vec<Pointer> = read_json(&dir.join("pointers.json"))?;
            let gone: Vec<u64> = ptrs
                .iter()
                .map(Pointer::id)
                .filter(|i| ids.contains(i))
                .collect();
            if gone.is_empty() {
                continue;
            }
            let mut store =
                RvfStore::open(&dir.join("hot.rvf")).map_err(|e| Error::Hot(format!("{e:?}")))?;
            store
                .delete(&gone)
                .map_err(|e| Error::Hot(format!("{e:?}")))?;
            store.close().map_err(|e| Error::Hot(format!("{e:?}")))?;
            ptrs.retain(|p| !ids.contains(&p.id()));
            write_synced(&dir.join("pointers.json"), &serde_json::to_vec(&ptrs)?)?;
            let m = self.manifest(&name)?;
            let head = Head {
                seq: m.head_seq,
                digest: m.head_digest.clone(),
                registry_revision: m.registry_revision.clone(),
            };
            let manifest =
                self.manifest_for(&dir, m.generation, Tier::Hot, &m.model, ptrs.len(), &head)?;
            write_synced(
                &dir.join("manifest.json"),
                &serde_json::to_vec_pretty(&manifest)?,
            )?;
        }
        Ok(())
    }

    /// Every pointer physically present in a live file, tombstoned ones included (the purge
    /// re-check of Section 6 step 10).
    ///
    /// # Errors
    ///
    /// I/O or parse error.
    pub fn physical_pointers(&self, name: &str) -> Result<Vec<Pointer>, Error> {
        read_json(&self.root.join(name).join("pointers.json"))
    }

    fn create_hot(&mut self, model: &ModelKey, head: &Head) -> Result<String, Error> {
        let n = self.next_number()?;
        let tmp = self.root.join(format!("tmp-{n}"));
        fs::create_dir_all(&tmp)?;
        let opts = RvfOptions {
            dimension: u16::try_from(model.dim).map_err(|_| Error::Hot("dimension".into()))?,
            metric: DistanceMetric::Cosine,
            ..RvfOptions::default()
        };
        let store = RvfStore::create(&tmp.join("hot.rvf"), opts)
            .map_err(|e| Error::Hot(format!("{e:?}")))?;
        store.close().map_err(|e| Error::Hot(format!("{e:?}")))?;
        write_synced(&tmp.join("pointers.json"), b"[]")?;
        let manifest = self.manifest_for(&tmp, n, Tier::Hot, model, 0, head)?;
        write_synced(
            &tmp.join("manifest.json"),
            &serde_json::to_vec_pretty(&manifest)?,
        )?;
        let name = format!("hot-{n}");
        fs::rename(&tmp, self.root.join(&name))?;
        sync_dir(&self.root)?;
        let mut live = self.live.clone();
        live.hot.insert(model.tag(), name.clone());
        live.token = live.token.max(self.ctx.fencing_token);
        self.publish(live)?;
        Ok(name)
    }

    /// The vectors of `pointers` held by the hot store of `model` (the PG-5 copy).
    ///
    /// # Errors
    ///
    /// A store error.
    pub fn hot_vectors(
        &self,
        model: &ModelKey,
        pointers: &[Pointer],
    ) -> Result<BTreeMap<u64, Vec<f32>>, Error> {
        let Some(name) = self.live.hot.get(&model.tag()) else {
            return Ok(BTreeMap::new());
        };
        if !self.manifest(name)?.model.same_model(model) {
            return Ok(BTreeMap::new());
        }
        let want: BTreeSet<u64> = pointers.iter().map(Pointer::id).collect();
        let store = RvfStore::open_readonly(&self.root.join(name).join("hot.rvf"))
            .map_err(|e| Error::Hot(format!("{e:?}")))?;
        Ok(store
            .iter_vectors()
            .filter(|(id, _)| want.contains(id))
            .map(|(id, v)| (id, v.to_vec()))
            .collect())
    }

    fn query_hot(&self, name: &str, v: &[f32], k: usize) -> Result<Vec<(Pointer, f32)>, Error> {
        let by_id: BTreeMap<u64, Pointer> = self
            .pointers(name)?
            .into_iter()
            .map(|p| (p.id(), p))
            .collect();
        if by_id.is_empty() {
            return Ok(Vec::new());
        }
        let store = RvfStore::open_readonly(&self.root.join(name).join("hot.rvf"))
            .map_err(|e| Error::Hot(format!("{e:?}")))?;
        let hits = store
            .query(v, k, &QueryOptions::default())
            .map_err(|e| Error::Hot(format!("{e:?}")))?;
        Ok(hits
            .into_iter()
            .filter_map(|h| {
                by_id
                    .get(&h.id)
                    .map(|p| (p.clone(), hot_similarity(h.distance)))
            })
            .collect())
    }

    fn query_cold(&self, name: &str, v: &[f32], k: usize) -> Result<Vec<(Pointer, f32)>, Error> {
        let by_id: BTreeMap<u64, Pointer> = self
            .pointers(name)?
            .into_iter()
            .map(|p| (p.id(), p))
            .collect();
        if by_id.is_empty() {
            return Ok(Vec::new());
        }
        let idx = DiskAnnIndex::load_mmap(&self.root.join(name))
            .map_err(|e| Error::Cold(format!("{e:?}")))?;
        let hits = idx
            .search(v, k.min(by_id.len().max(1)))
            .map_err(|e| Error::Cold(format!("{e:?}")))?;
        Ok(hits
            .into_iter()
            .filter_map(|h| {
                let id: u64 = h.id.parse().ok()?;
                by_id
                    .get(&id)
                    .map(|p| (p.clone(), cold_similarity(h.distance)))
            })
            .collect())
    }
}

impl PagingIndex for TieredIndex {
    fn admit(
        &mut self,
        model: &ModelKey,
        items: &[(Pointer, Vec<f32>)],
        head: &Head,
    ) -> Result<(), Error> {
        if items.iter().any(|(_, v)| v.len() != model.dim) {
            return Err(Error::ModelMismatch {
                store: model.tag(),
                vector: "vector of another dimension".into(),
            });
        }
        let name = match self.live.hot.get(&model.tag()) {
            Some(n) => n.clone(),
            None => self.create_hot(model, head)?,
        };
        self.ingest_into(&name, model, items, head)
    }

    fn retire(&mut self, pointers: &[Pointer]) -> Result<(), Error> {
        self.retire_hot(pointers)?;
        let ids: BTreeSet<u64> = pointers.iter().map(Pointer::id).collect();
        for name in self.live.cold.clone() {
            let all: Vec<Pointer> = read_json(&self.root.join(&name).join("pointers.json"))?;
            let mut dead = self.tombstones(&name)?;
            let before = dead.len();
            dead.extend(all.iter().map(Pointer::id).filter(|i| ids.contains(i)));
            if dead.len() != before {
                write_synced(
                    &self.root.join(&name).join("tombstones.json"),
                    &serde_json::to_vec(&dead)?,
                )?;
            }
        }
        Ok(())
    }

    fn query(&self, model: &ModelKey, vector: &[f32], k: usize) -> Result<Vec<Hit>, Error> {
        let mut best: BTreeMap<(String, String, u64, u64), Hit> = BTreeMap::new();
        for name in self.live.names() {
            let m = self.manifest(&name)?;
            if !m.model.same_model(model) {
                continue;
            }
            let hits = match m.tier {
                Tier::Hot => self.query_hot(&name, vector, k)?,
                Tier::Cold => self.query_cold(&name, vector, k)?,
            };
            for (pointer, score) in hits {
                let key = pointer.span_key();
                if best.get(&key).is_none_or(|h| h.score < score) {
                    best.insert(
                        key,
                        Hit {
                            pointer,
                            score,
                            source: name.clone(),
                            model: m.model.clone(),
                        },
                    );
                }
            }
        }
        let mut out: Vec<Hit> = best.into_values().collect();
        out.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.pointer.cmp(&b.pointer)));
        out.truncate(k);
        Ok(out)
    }

    fn build_cold(
        &mut self,
        model: &ModelKey,
        items: &[(Pointer, Vec<f32>)],
        replaces: &[String],
        head: &Head,
    ) -> Result<String, Error> {
        let n = self.next_number()?;
        let tmp = self.root.join(format!("tmp-{n}"));
        fs::create_dir_all(&tmp)?;
        let mut idx = DiskAnnIndex::new(DiskAnnConfig {
            dim: model.dim,
            max_degree: MAX_DEGREE,
            ..DiskAnnConfig::default()
        });
        for (p, v) in items {
            if v.len() != model.dim {
                return Err(Error::ModelMismatch {
                    store: model.tag(),
                    vector: "vector of another dimension".into(),
                });
            }
            idx.insert(p.id().to_string(), v.clone())
                .map_err(|e| Error::Cold(format!("{e:?}")))?;
        }
        idx.build().map_err(|e| Error::Cold(format!("{e:?}")))?;
        idx.save(&tmp).map_err(|e| Error::Cold(format!("{e:?}")))?;
        let pointers: Vec<&Pointer> = items.iter().map(|(p, _)| p).collect();
        write_synced(&tmp.join("pointers.json"), &serde_json::to_vec(&pointers)?)?;
        for e in fs::read_dir(&tmp)? {
            let p = e?.path();
            if p.is_file() {
                fs::File::open(&p)?.sync_all()?;
            }
        }
        let manifest = self.manifest_for(&tmp, n, Tier::Cold, model, items.len(), head)?;
        write_synced(
            &tmp.join("manifest.json"),
            &serde_json::to_vec_pretty(&manifest)?,
        )?;
        // Verify against the manifest before it can go live.
        if checksums(&tmp)? != manifest.files {
            return Err(Error::Manifest(
                format!("tmp-{n}"),
                "checksum after write".into(),
            ));
        }
        let name = format!("gen-{n}");
        fs::rename(&tmp, self.root.join(&name))?;
        sync_dir(&self.root)?;
        self.faults.hit("cold.before_swap")?;
        let mut live = self.live.clone();
        live.cold.retain(|c| !replaces.contains(c));
        live.cold.push(name.clone());
        live.token = live.token.max(self.ctx.fencing_token);
        self.publish(live)?;
        self.faults.hit("cold.after_swap")?;
        for old in replaces {
            let p = self.root.join(old);
            if p.exists() {
                fs::remove_dir_all(p)?;
            }
        }
        sync_dir(&self.root)?;
        Ok(name)
    }

    fn purge_hot(&mut self, model: &ModelKey, head: &Head) -> Result<(), Error> {
        let Some(name) = self.live.hot.get(&model.tag()).cloned() else {
            return Ok(());
        };
        let dir = self.root.join(&name);
        let mut store =
            RvfStore::open(&dir.join("hot.rvf")).map_err(|e| Error::Hot(format!("{e:?}")))?;
        store.compact().map_err(|e| Error::Hot(format!("{e:?}")))?;
        store.close().map_err(|e| Error::Hot(format!("{e:?}")))?;
        self.faults.hit("hot.after_compact")?;
        let m = self.manifest(&name)?;
        let manifest =
            self.manifest_for(&dir, m.generation, Tier::Hot, &m.model, m.pointers, head)?;
        write_synced(
            &dir.join("manifest.json"),
            &serde_json::to_vec_pretty(&manifest)?,
        )?;
        Ok(())
    }

    fn drop_file(&mut self, name: &str) -> Result<(), Error> {
        let mut live = self.live.clone();
        live.hot.retain(|_, v| v != name);
        live.cold.retain(|v| v != name);
        self.publish(live)?;
        let p = self.root.join(name);
        if p.exists() {
            fs::remove_dir_all(p)?;
        }
        sync_dir(&self.root)?;
        Ok(())
    }

    fn reset(&mut self) -> Result<(), Error> {
        for name in self.live.names() {
            self.drop_file(&name)?;
        }
        Ok(())
    }

    fn health(&self) -> Health {
        self.health.clone()
    }
}
