//! Accelerator identity from sysfs: AIP index → PCI bus address, NUMA node, module id.
//!
//! On 8G `hl-smi topo -N` mislabels cards 1 and 5, so the card map is read from
//! `/sys/class/accel/accelN/device` (a link to the PCI device whose basename is
//! the bus address) and never from `hl-smi`. Cards are keyed by bus address;
//! the AIP index and module id are attributes.
//!
//! "Ours" is resolved once and persisted ([`resolve_persisted`]): the AIP index
//! has moved between boots on 8G, so a later shuffle must not retarget the
//! series. The persisted bus list is sent with every reading.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// One accelerator as sysfs describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// PCI bus address (BDF), lowercase, e.g. `0000:cd:00.0`. The primary key.
    pub bus_id: String,
    /// The `N` of `accelN` (the AIP / hl-smi index).
    pub aip_index: u32,
    /// `device/module_id`, when present.
    pub module_id: Option<u32>,
    /// `device/numa_node`, when present and not `-1`.
    pub numa_node: Option<u32>,
}

/// Every `accelN` under `root` (normally `/sys/class/accel`), sorted by index.
/// Entries without a `device` link (such as `accel_controlD*`) are skipped.
///
/// # Errors
///
/// When `root` cannot be listed.
pub fn discover(root: &Path) -> std::io::Result<Vec<Card>> {
    let mut cards = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(index) = name
            .strip_prefix("accel")
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let dev = entry.path().join("device");
        let Ok(target) = fs::canonicalize(&dev) else {
            continue;
        };
        let Some(bus_id) = target
            .file_name()
            .map(|b| b.to_string_lossy().to_ascii_lowercase())
        else {
            continue;
        };
        cards.push(Card {
            bus_id,
            aip_index: index,
            module_id: read_u32(&dev.join("module_id")),
            numa_node: read_u32(&dev.join("numa_node")),
        });
    }
    cards.sort_by_key(|c| c.aip_index);
    Ok(cards)
}

fn read_u32(p: &Path) -> Option<u32> {
    fs::read_to_string(p).ok()?.trim().parse().ok()
}

/// Splits `all` into the cards whose AIP index is in `ours` and the rest.
///
/// # Errors
///
/// Names each index in `ours` that sysfs does not have, so a misconfigured
/// "ours" never silently reports nothing.
pub fn split_ours(all: &[Card], ours: &[u32]) -> Result<(Vec<Card>, Vec<Card>), String> {
    let missing: Vec<String> = ours
        .iter()
        .filter(|i| !all.iter().any(|c| c.aip_index == **i))
        .map(u32::to_string)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "configured cards not in sysfs: accel{}",
            missing.join(", accel")
        ));
    }
    let (mine, rest): (Vec<Card>, Vec<Card>) = all
        .iter()
        .cloned()
        .partition(|c| ours.contains(&c.aip_index));
    Ok((mine, rest))
}

/// Which cards are ours, as resolved and persisted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ours {
    /// The operator setting, such as `6,7` or `0000:cd:00.0,0000:b4:00.0`.
    pub config: String,
    /// `aip_index` or `bus_id`.
    pub resolved_as: String,
    /// PCI bus addresses, lowercase.
    pub bus_ids: Vec<String>,
}

/// The `config` value that means "no cards are ours" (no-claim mode).
pub const NO_CLAIM: &str = "none";

impl Ours {
    /// No cards claimed: `config` [`NO_CLAIM`], `resolved_as` `bus_id`, no buses.
    ///
    /// On the wire this is `{"config":"none","resolved_as":"bus_id","bus_ids":[]}`:
    /// an empty bus list, never a default pair or a guessed one.
    #[must_use]
    pub fn unclaimed() -> Self {
        Self {
            config: NO_CLAIM.into(),
            resolved_as: "bus_id".into(),
            bus_ids: Vec::new(),
        }
    }

    /// True when no card is claimed.
    #[must_use]
    pub fn is_unclaimed(&self) -> bool {
        self.bus_ids.is_empty()
    }
}

/// True when `config` asks for no-claim mode: empty, blank, or `none`.
#[must_use]
pub fn is_no_claim(config: &str) -> bool {
    let items = normalise(config);
    items.is_empty() || items == [NO_CLAIM]
}

/// True for a PCI address `dddd:bb:dd.f` in lowercase hex.
#[must_use]
pub fn is_bus(s: &str) -> bool {
    let b = s.as_bytes();
    let hex = |c: &u8| c.is_ascii_digit() || (b'a'..=b'f').contains(c);
    b.len() == 12
        && b[4] == b':'
        && b[7] == b':'
        && b[10] == b'.'
        && b.iter()
            .enumerate()
            .all(|(i, c)| [4, 7, 10].contains(&i) || hex(c))
}

/// The comma list, trimmed, lowercased, without empties: `"6, 7"` and `"6,7"` agree.
fn normalise(config: &str) -> Vec<String> {
    config
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn resolve_fresh(items: &[String], config: &str, all: &[Card]) -> Result<Ours, String> {
    if items.iter().all(|s| is_bus(s)) {
        if let Some(b) = items.iter().find(|b| !all.iter().any(|c| &c.bus_id == *b)) {
            return Err(format!("configured bus {b} is not in sysfs"));
        }
        return Ok(Ours {
            config: config.to_owned(),
            resolved_as: "bus_id".into(),
            bus_ids: items.to_vec(),
        });
    }
    let idx = items
        .iter()
        .map(|s| {
            s.trim_start_matches("accel")
                .parse::<u32>()
                .map_err(|_| format!("ours: bad card {s:?}"))
        })
        .collect::<Result<Vec<u32>, String>>()?;
    let (mine, _) = split_ours(all, &idx)?;
    let bus_ids = idx
        .iter()
        .filter_map(|i| mine.iter().find(|c| c.aip_index == *i))
        .map(|c| c.bus_id.clone())
        .collect();
    Ok(Ours {
        config: config.to_owned(),
        resolved_as: "aip_index".into(),
        bus_ids,
    })
}

/// Resolves `config` once and persists it; later starts reuse the persisted buses.
///
/// `config` is a comma list of AIP indices (`6,7` or `accel6,accel7`) or of bus
/// addresses. The state file is read first: when it holds a resolution of the
/// same (normalised) `config`, its buses are used even if sysfs now maps those
/// indices elsewhere or is not readable yet; the second value is then a warning
/// to log. Otherwise sysfs is read, and the fresh resolution is written to
/// `state_file` atomically (temp file and rename).
///
/// # Errors
///
/// A malformed `config`; a state file that exists but is unreadable, corrupt or
/// holds an invalid bus (it is never silently replaced: delete it to
/// re-resolve); an index or bus sysfs does not have.
///
/// No-claim mode: an empty `config` or `none` ([`is_no_claim`]) returns
/// [`Ours::unclaimed`] without reading sysfs and without reading or writing
/// `state_file`, so nothing is persisted that could later lock a bus list. An
/// existing `state_file` is left as it is and named in the warning.
pub fn resolve_persisted(
    config: &str,
    sysfs: &Path,
    state_file: &Path,
) -> Result<(Ours, Option<String>), String> {
    if is_no_claim(config) {
        let warn = state_file.exists().then(|| {
            format!(
                "no-claim mode: {} exists and is ignored (not read, not changed)",
                state_file.display()
            )
        });
        return Ok((Ours::unclaimed(), warn));
    }
    let items = normalise(config);
    let saved = match fs::read(state_file) {
        Ok(bytes) => {
            let o: Ours = serde_json::from_slice(&bytes).map_err(|e| {
                format!(
                    "{} is corrupt ({e}); delete it to re-resolve ours",
                    state_file.display()
                )
            })?;
            if o.bus_ids.is_empty() || !o.bus_ids.iter().all(|b| is_bus(b)) {
                return Err(format!(
                    "{} holds an invalid bus list; delete it to re-resolve ours",
                    state_file.display()
                ));
            }
            Some(o)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("reading {}: {e}", state_file.display())),
    };
    if let Some(saved) = saved.filter(|o| normalise(&o.config) == items) {
        let warn = match discover(sysfs)
            .map_err(|e| e.to_string())
            .and_then(|all| resolve_fresh(&items, config, &all))
        {
            Ok(fresh) if fresh.bus_ids == saved.bus_ids => None,
            Ok(fresh) => Some(format!(
                "persisted ours {:?} differs from what sysfs maps {} to today ({:?}); keeping the persisted \
                 buses. Delete {} to re-resolve.",
                saved.bus_ids,
                saved.config,
                fresh.bus_ids,
                state_file.display()
            )),
            Err(e) => Some(format!(
                "sysfs check skipped ({e}); using the persisted buses {:?}",
                saved.bus_ids
            )),
        };
        return Ok((saved, warn));
    }
    let all = discover(sysfs).map_err(|e| format!("reading {}: {e}", sysfs.display()))?;
    let fresh = resolve_fresh(&items, config, &all)?;
    let dir = state_file
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let bytes = serde_json::to_vec_pretty(&fresh).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!(".ours.json.{}.tmp", std::process::id()));
    fs::write(&tmp, bytes)
        .and_then(|()| fs::rename(&tmp, state_file))
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("writing {}: {e}", state_file.display())
        })?;
    Ok((fresh, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// Builds a fake `/sys/class/accel` with the given (index, bdf, numa, module).
    fn fake_sysfs(root: &Path, cards: &[(u32, &str, i32, u32)]) {
        let devices = root.join("devices");
        let class = root.join("class");
        fs::create_dir_all(&class).expect("mkdir class");
        for (idx, bdf, numa, module) in cards {
            let dev = devices.join(bdf);
            fs::create_dir_all(&dev).expect("mkdir dev");
            fs::write(dev.join("numa_node"), format!("{numa}\n")).expect("numa");
            fs::write(dev.join("module_id"), format!("{module}\n")).expect("module");
            let a = class.join(format!("accel{idx}"));
            fs::create_dir_all(&a).expect("mkdir accel");
            symlink(&dev, a.join("device")).expect("link");
        }
        fs::create_dir_all(class.join("accel_controlD0")).expect("control");
    }

    #[test]
    fn keys_by_bus_address_from_sysfs() {
        let d = tempfile::tempdir().expect("tempdir");
        // 8G's real layout for a few cards: module id is not the AIP index.
        fake_sysfs(
            d.path(),
            &[
                (1, "0000:B3:00.0", 1, 6),
                (6, "0000:cd:00.0", 1, 4),
                (7, "0000:b4:00.0", 1, 7),
            ],
        );
        let all = discover(&d.path().join("class")).expect("discover");
        assert_eq!(all.len(), 3, "accel_controlD0 skipped");
        assert_eq!(
            all[0],
            Card {
                bus_id: "0000:b3:00.0".into(),
                aip_index: 1,
                module_id: Some(6),
                numa_node: Some(1)
            }
        );
        let (ours, rest) = split_ours(&all, &[6, 7]).expect("split");
        assert_eq!(
            ours.iter().map(|c| c.bus_id.as_str()).collect::<Vec<_>>(),
            ["0000:cd:00.0", "0000:b4:00.0"]
        );
        assert_eq!(rest.len(), 1);
    }

    #[test]
    fn ours_is_persisted_and_survives_an_index_shuffle() {
        let d = tempfile::tempdir().expect("tempdir");
        let state = d.path().join("state/ours.json");
        let sys = d.path().join("a");
        fake_sysfs(
            &sys,
            &[(6, "0000:cd:00.0", 1, 5), (7, "0000:b4:00.0", 1, 7)],
        );
        let (o, w) = resolve_persisted("6,7", &sys.join("class"), &state).expect("resolve");
        assert_eq!(o.bus_ids, ["0000:cd:00.0", "0000:b4:00.0"]);
        assert_eq!(o.resolved_as, "aip_index");
        assert!(w.is_none());
        // After a reboot the indices point at other cards: the persisted buses win.
        let sys2 = d.path().join("b");
        fake_sysfs(
            &sys2,
            &[(6, "0000:cc:00.0", 1, 4), (7, "0000:cd:00.0", 1, 5)],
        );
        let (o2, w2) = resolve_persisted("6,7", &sys2.join("class"), &state).expect("reuse");
        assert_eq!(o2.bus_ids, ["0000:cd:00.0", "0000:b4:00.0"]);
        assert!(w2.expect("warning").contains("persisted"));
        // "6, 7" is the same setting; a missing sysfs still uses the persisted buses.
        let (o4, w4) =
            resolve_persisted("6, 7", &d.path().join("gone"), &state).expect("persisted");
        assert_eq!(o4.bus_ids, ["0000:cd:00.0", "0000:b4:00.0"]);
        assert!(w4.expect("warning").contains("sysfs check skipped"));
        // A corrupt state file is refused, never silently replaced.
        std::fs::write(&state, b"{trunc").expect("corrupt");
        let e = resolve_persisted("6,7", &sys.join("class"), &state).expect_err("corrupt");
        assert!(e.contains("corrupt"), "{e}");
        // An explicit bus list needs no index at all.
        let (o3, _) = resolve_persisted(
            "0000:cd:00.0",
            &sys.join("class"),
            &d.path().join("o3.json"),
        )
        .expect("bus");
        assert_eq!(o3.resolved_as, "bus_id");
    }

    #[test]
    fn no_claim_resolves_to_nothing_and_writes_no_state() {
        let d = tempfile::tempdir().expect("tempdir");
        let state = d.path().join("state/ours.json");
        let sys = d.path().join("a");
        fake_sysfs(
            &sys,
            &[(6, "0000:cd:00.0", 1, 5), (7, "0000:b4:00.0", 1, 7)],
        );
        for config in ["", " ", ",", "none", " NONE "] {
            let (o, w) = resolve_persisted(config, &sys.join("class"), &state).expect("no-claim");
            assert_eq!(o, Ours::unclaimed(), "{config:?}");
            assert!(o.is_unclaimed() && o.bus_ids.is_empty());
            assert!(w.is_none());
            assert!(!state.exists(), "no ours.json for {config:?}");
            assert!(
                !state.parent().expect("dir").exists(),
                "no state dir for {config:?}"
            );
        }
        // No sysfs needed at all.
        let (o, _) = resolve_persisted("none", &d.path().join("gone"), &state).expect("no sysfs");
        assert!(o.is_unclaimed());
        // A stale claim on disk is neither used nor changed, and is named.
        std::fs::create_dir_all(state.parent().expect("dir")).expect("mkdir");
        let stale = br#"{"config":"6,7","resolved_as":"aip_index","bus_ids":["0000:cd:00.0","0000:b4:00.0"]}"#;
        std::fs::write(&state, stale).expect("stale");
        let (o, w) = resolve_persisted("", &sys.join("class"), &state).expect("stale ignored");
        assert!(o.is_unclaimed());
        assert!(w.expect("warning").contains("ignored"));
        assert_eq!(std::fs::read(&state).expect("read"), stale);
        // Wire shape.
        assert_eq!(
            serde_json::to_value(Ours::unclaimed()).expect("json"),
            serde_json::json!({"config": "none", "resolved_as": "bus_id", "bus_ids": []})
        );
    }

    #[test]
    fn missing_configured_card_is_an_error() {
        let d = tempfile::tempdir().expect("tempdir");
        fake_sysfs(d.path(), &[(6, "0000:cd:00.0", 1, 4)]);
        let all = discover(&d.path().join("class")).expect("discover");
        let err = split_ours(&all, &[6, 7]).expect_err("accel7 missing");
        assert!(err.contains("accel7"), "{err}");
    }
}
