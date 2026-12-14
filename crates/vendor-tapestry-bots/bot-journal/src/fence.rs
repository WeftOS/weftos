//! The writer fence token: a monotonic number persisted in the host's data directory.
//!
//! A host claims the next token each time it takes the single-host lock, and every journal
//! write carries it. A host that was replaced keeps its old token, so once the newer host
//! has claimed, the file holds a higher number and the older host's writes are refused with
//! [`Error::StaleToken`]. The token never resets: a file that is missing (beside existing
//! data), unreadable or damaged stops the host from starting (fail closed).

use std::fs;
use std::io;
use std::path::Path;

use crate::Error;
use crate::keys::sha256_hex;

/// How the fence file was not usable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FenceFault {
    /// The file is gone although the directory already holds data written under an earlier
    /// token; starting from 1 again would let a stale host's writes pass.
    Missing,
    /// The file exists but does not parse or fails its check (a truncation or an edit).
    Corrupt,
    /// The token is at the largest value; no later claim is possible.
    Exhausted,
}

impl std::fmt::Display for FenceFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Missing => "the file is missing but earlier writes exist",
            Self::Corrupt => "the file is damaged",
            Self::Exhausted => "no larger token exists",
        })
    }
}

impl std::error::Error for FenceFault {}

/// Whether the data directory already holds writes made under an earlier token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriorWrites {
    /// A new directory: a missing fence file means a first start, and the token starts at 1.
    None,
    /// Earlier writes exist: a missing fence file is a [`FenceFault::Missing`].
    Present,
}

impl PriorWrites {
    /// `Present` when `found` is true.
    #[must_use]
    pub fn found(found: bool) -> Self {
        if found { Self::Present } else { Self::None }
    }
}

const MAGIC: &str = "weft-fence-v1";

/// The check word that binds a token to the file format, so a cut or edited file is caught.
fn check(token: u64) -> String {
    sha256_hex(format!("{MAGIC}:{token}").as_bytes())[..16].to_owned()
}

fn encode(token: u64) -> String {
    format!("{MAGIC} {token} {}\n", check(token))
}

fn decode(text: &str) -> Result<u64, Error> {
    let mut parts = text.trim_end_matches('\n').split(' ');
    let (Some(MAGIC), Some(token), Some(sum), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(Error::Fence(FenceFault::Corrupt));
    };
    let token: u64 = token
        .parse()
        .map_err(|_| Error::Fence(FenceFault::Corrupt))?;
    if token == 0 || sum != check(token) {
        return Err(Error::Fence(FenceFault::Corrupt));
    }
    Ok(token)
}

/// Reads the token the file holds.
///
/// # Errors
///
/// [`Error::Fence`] with [`FenceFault::Missing`] when the file is not there, or
/// [`FenceFault::Corrupt`] when it does not parse or fails its check; I/O failures.
pub fn current(path: &Path) -> Result<u64, Error> {
    match fs::read(path) {
        Ok(bytes) => {
            let text =
                std::str::from_utf8(&bytes).map_err(|_| Error::Fence(FenceFault::Corrupt))?;
            decode(text)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Error::Fence(FenceFault::Missing)),
        Err(e) => Err(e.into()),
    }
}

/// Claims the next token: the file's value plus one, written durably before it is returned.
/// A directory with no earlier writes ([`PriorWrites::None`]) and no file starts at 1.
///
/// The caller holds the single-host lock; two claimers at once are not guarded here.
///
/// # Errors
///
/// [`Error::Fence`] for a missing file beside earlier writes, a damaged file, or a token
/// that cannot grow; I/O failures of the write.
pub fn claim(path: &Path, prior: PriorWrites) -> Result<u64, Error> {
    let next = match current(path) {
        Ok(t) => t
            .checked_add(1)
            .ok_or(Error::Fence(FenceFault::Exhausted))?,
        Err(Error::Fence(FenceFault::Missing)) if prior == PriorWrites::None => 1,
        Err(e) => return Err(e),
    };
    crate::durable::write_synced_replace(
        &path.with_extension("tmp"),
        path,
        encode(next).as_bytes(),
    )?;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("host.fence");
        (dir, path)
    }

    #[test]
    fn a_new_directory_starts_at_one_and_every_claim_bumps() {
        let (_d, path) = file();
        assert_eq!(claim(&path, PriorWrites::None).expect("first"), 1);
        assert_eq!(claim(&path, PriorWrites::Present).expect("second"), 2);
        assert_eq!(claim(&path, PriorWrites::Present).expect("third"), 3);
        assert_eq!(current(&path).expect("read"), 3);
    }

    #[test]
    fn a_missing_file_beside_earlier_writes_fails_closed() {
        let (_d, path) = file();
        assert!(matches!(
            claim(&path, PriorWrites::Present),
            Err(Error::Fence(FenceFault::Missing))
        ));
        assert!(!path.exists(), "no reset to 1 was written");
    }

    #[test]
    fn a_damaged_file_fails_closed_and_is_left_alone() {
        for bad in [
            "",
            "7",
            "weft-fence-v1 3 0000000000000000\n",
            "weft-fence-v1 0 x\n",
        ] {
            let (_d, path) = file();
            fs::write(&path, bad).expect("write");
            assert!(
                matches!(
                    claim(&path, PriorWrites::None),
                    Err(Error::Fence(FenceFault::Corrupt))
                ),
                "{bad:?}"
            );
            assert_eq!(fs::read_to_string(&path).expect("read"), bad);
        }
    }

    #[test]
    fn a_truncated_file_is_damaged() {
        let (_d, path) = file();
        claim(&path, PriorWrites::None).expect("claim");
        let text = fs::read_to_string(&path).expect("read");
        fs::write(&path, &text[..text.len() - 6]).expect("cut");
        assert!(matches!(
            current(&path),
            Err(Error::Fence(FenceFault::Corrupt))
        ));
    }

    #[test]
    fn the_largest_token_cannot_be_claimed_again() {
        let (_d, path) = file();
        fs::write(&path, encode(u64::MAX)).expect("write");
        assert!(matches!(
            claim(&path, PriorWrites::Present),
            Err(Error::Fence(FenceFault::Exhausted))
        ));
    }
}
