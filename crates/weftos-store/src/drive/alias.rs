//! One file under two spellings.
//!
//! A volume that ignores case or Unicode form takes two names for one file, so removing the old
//! one, after another device renamed it, would remove the new one. Which names are one is asked of
//! the disk (device and inode); the names are only used to choose what to ask about.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::Result;

/// The paths of one [`skeleton`] that are on their way out, and on disk.
#[derive(Default)]
struct Group<'a> {
    going: Vec<(&'a str, FileId)>,
    /// Their names in lower case.
    lower: HashSet<String>,
    ascii: bool,
}

/// For each of `going` whose file on disk is also that of one of `others`, under another spelling:
/// that other. A hard link is not: both names are then listed, and removing one leaves the other.
pub(crate) fn find<'a, 'b>(dest: &Path, going: impl Iterator<Item = &'a str>, others: impl Iterator<Item = &'b str>) -> Result<HashMap<String, String>> {
    let mut groups: HashMap<String, Group<'a>> = HashMap::new();
    let mut leaving = HashSet::new();
    for rel in going {
        leaving.insert(rel);
        let Some(id) = id(&dest.join(rel)) else { continue };
        let group = groups.entry(skeleton(rel)).or_insert_with(|| Group { ascii: true, ..Group::default() });
        group.going.push((rel, id));
        group.lower.insert(rel.to_lowercase());
        group.ascii &= rel.is_ascii();
    }
    let mut found = HashMap::new();
    if groups.is_empty() {
        return Ok(found);
    }
    let mut names = Names::default();
    let mut key = String::new();
    for other in others {
        key.clear();
        key.extend(other.chars().filter(|c| kept(*c)));
        let Some(group) = groups.get(&key) else { continue };
        // Two ASCII names can only be one file by case.
        if other.is_ascii() && group.ascii && !group.lower.contains(&other.to_ascii_lowercase()) {
            continue;
        }
        if leaving.contains(other) {
            continue;
        }
        let Some(theirs) = id(&dest.join(other)) else { continue };
        for (rel, _) in group.going.iter().filter(|(_, ours)| *ours == theirs) {
            if found.contains_key(*rel) || (names.there(dest, rel)? && names.there(dest, other)?) {
                continue;
            }
            found.insert((*rel).to_owned(), other.to_owned());
        }
    }
    Ok(found)
}

/// Give the file at `rel` the spelling `live`, which names the same file. Some volumes take a
/// rename between two forms of one name as nothing to do, so it then goes by way of a third name,
/// an ordinary one: a run stopped there leaves a file that is sent like any other.
pub(crate) fn respell(dest: &Path, rel: &str, live: &str) -> Result<()> {
    let to = dest.join(live);
    std::fs::rename(dest.join(rel), &to)?;
    if Names::default().there(dest, live)? {
        return Ok(());
    }
    let mut via = to.clone().into_os_string();
    via.push(format!(".local-{}", ulid::Ulid::new().to_string().to_lowercase()));
    std::fs::rename(&to, &via)?;
    std::fs::rename(&via, &to)?;
    Ok(())
}

/// What neither case nor a Unicode form changes in a name: its ASCII other than letters, less the
/// few characters that a mark or a singleton can turn into.
fn skeleton(rel: &str) -> String {
    rel.chars().filter(|c| kept(*c)).collect()
}

fn kept(c: char) -> bool {
    c.is_ascii() && !c.is_ascii_alphabetic() && !matches!(c, '<' | '=' | '>' | ';' | '`')
}

#[cfg(unix)]
type FileId = (u64, u64);

#[cfg(unix)]
fn id(path: &Path) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).map(|m| (m.dev(), m.ino())).ok()
}

#[cfg(not(unix))]
type FileId = PathBuf;

#[cfg(not(unix))]
fn id(path: &Path) -> Option<FileId> {
    std::fs::canonicalize(path).ok()
}

/// The names in the folders looked into, so that each is listed once.
#[derive(Default)]
pub(crate) struct Names(HashMap<PathBuf, HashSet<OsString>>);

impl Names {
    /// Whether a file is at `rel` under exactly that name, through real folders only. A volume
    /// that ignores case answers a `stat` for a name it does not hold.
    pub(crate) fn there(&mut self, dest: &Path, rel: &str) -> Result<bool> {
        let mut at = dest.to_owned();
        let mut parts = rel.split('/').peekable();
        while let Some(part) = parts.next() {
            if !self.0.contains_key(&at) {
                let names = match std::fs::read_dir(&at) {
                    Ok(entries) => entries.map(|e| e.map(|e| e.file_name())).collect::<std::io::Result<_>>()?,
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => HashSet::new(),
                    Err(e) => return Err(e.into()),
                };
                self.0.insert(at.clone(), names);
            }
            if !self.0[&at].contains(std::ffi::OsStr::new(part)) {
                return Ok(false);
            }
            at.push(part);
            let Ok(md) = std::fs::symlink_metadata(&at) else { return Ok(false) };
            if md.is_dir() != parts.peek().is_some() {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
