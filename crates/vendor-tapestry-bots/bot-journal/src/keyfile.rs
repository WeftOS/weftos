//! The host's persistent keys: the owner key (quarantine and sealed set at rest) and the
//! host signing key, kept in one private file so a restart sees the same keys.
//!
//! The file is created on first start from the operating system's CSPRNG with mode 0600,
//! and a file that group or others can read is refused. Key bytes never appear in an error,
//! a `Debug` output or a log line. Where the file lives and how a key is rotated is the
//! owner's decision; this module only loads and creates.

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::Path;

use crate::Error;
use crate::keys::{HostKey, OwnerKey, hex, random_32, sha256_hex, unhex};

const HEADER: &str = "bot-journal-keys v1";

/// The owner key and the host signing key of one host.
#[derive(Debug, Clone)]
pub struct HostKeys {
    /// Encrypts quarantine copies and the sealed set, and keys the sealed set's hashes.
    pub owner: OwnerKey,
    /// Signs the journal's records.
    pub host: HostKey,
}

impl HostKeys {
    /// Keys from parts. The key file is the production source; this is for tools and tests.
    #[must_use]
    pub fn new(owner: OwnerKey, host: HostKey) -> Self {
        Self { owner, host }
    }

    /// Loads the keys from `path`, creating the file with fresh keys when it does not exist.
    ///
    /// # Errors
    ///
    /// [`Error::KeyFile`] when the file is not a private regular file or does not parse,
    /// [`Error::Entropy`] when new keys cannot be made, or an I/O failure.
    pub fn load_or_create(path: &Path) -> Result<Self, Error> {
        match Self::load(path) {
            Err(Error::Io(e)) if e.kind() == ErrorKind::NotFound => {}
            other => return other,
        }
        Self::create(path)?;
        Self::load(path)
    }

    /// Loads the keys from an existing file.
    ///
    /// # Errors
    ///
    /// As [`HostKeys::load_or_create`]; a missing file is an I/O `NotFound`.
    pub fn load(path: &Path) -> Result<Self, Error> {
        let mut file = fs::File::open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(Error::KeyFile("not a regular file"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(Error::KeyFile(
                    "permissions too open (group or others can access the key file)",
                ));
            }
        }
        let mut text = String::new();
        file.read_to_string(&mut text)
            .map_err(|_| Error::KeyFile("not readable text"))?;
        parse(&text)
    }

    fn create(path: &Path) -> Result<(), Error> {
        let text = format!(
            "{HEADER}\nowner {}\nhost {}\n",
            hex(&random_32()?),
            hex(&random_32()?)
        );
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let mut tmp_name = path.file_name().unwrap_or_default().to_owned();
        tmp_name.push(".tmp");
        let tmp = path.with_file_name(tmp_name);
        match fs::remove_file(&tmp) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        // Linking never replaces an existing file, so a key file that appeared meanwhile wins.
        let linked = fs::hard_link(&tmp, path);
        let removed = fs::remove_file(&tmp);
        match linked {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        removed?;
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            crate::durable::sync_dir(parent)?;
        }
        Ok(())
    }
}

fn parse(text: &str) -> Result<HostKeys, Error> {
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Err(Error::KeyFile("unknown key file header"));
    }
    let mut owner = None;
    let mut host = None;
    for line in lines {
        match line.split_once(' ') {
            Some(("owner", v)) if owner.is_none() => owner = unhex::<32>(v),
            Some(("host", v)) if host.is_none() => host = unhex::<32>(v),
            _ => return Err(Error::KeyFile("unexpected line")),
        }
    }
    let (Some(owner), Some(host)) = (owner, host) else {
        return Err(Error::KeyFile("a key is missing or malformed"));
    };
    let probe = HostKey::from_seed("", host);
    let id = format!("host-{}", &sha256_hex(probe.verifying().as_bytes())[..16]);
    Ok(HostKeys {
        owner: OwnerKey::from_bytes(owner),
        host: HostKey::from_seed(&id, host),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What one load seals, the next load opens: the owner key is the same key after a
    /// restart (review 2026-12-11, Must-fix 3). Planted defect: fresh keys on every load.
    #[test]
    fn owner_key_survives_a_reload() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("k");
        let first = HostKeys::load_or_create(&path).expect("create");
        let sealed = first.owner.seal(b"quarantined bytes").expect("seal");
        let again = HostKeys::load_or_create(&path).expect("load");
        assert_eq!(
            again.owner.open(&sealed).expect("open"),
            b"quarantined bytes"
        );
    }

    #[test]
    fn debug_never_shows_key_material() {
        let dir = tempfile::tempdir().expect("tempdir");
        let keys = HostKeys::load_or_create(&dir.path().join("k")).expect("create");
        let shown = format!("{keys:?}");
        let text = fs::read_to_string(dir.path().join("k")).expect("read");
        for part in text.split_whitespace().filter(|w| w.len() == 64) {
            assert!(!shown.contains(part));
        }
    }
}
