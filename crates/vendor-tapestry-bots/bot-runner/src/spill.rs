//! Spill file writes (TR-17, TR-25): the bot's tool-output directory behind the
//! [`bot_core::ports::SpillStore`] port. The spill decision, cap and disclosure are pure
//! (`bot_core::spill`); this only writes. Node N15.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use bot_core::ports::{SpillName, SpillRef, SpillStore};
use bot_core::redacted::Redacted;

/// The tool-output directory of one conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirSpill {
    dir: PathBuf,
    shown: String,
}

impl DirSpill {
    /// A spill store writing under `dir`, reporting paths to the model under `shown` (the
    /// directory as the model's tools see it).
    ///
    /// # Errors
    ///
    /// The directory could not be created.
    pub fn open(dir: impl AsRef<Path>, shown: &str) -> io::Result<Self> {
        fs::create_dir_all(dir.as_ref())?;
        Ok(Self {
            dir: dir.as_ref().to_path_buf(),
            shown: shown.trim_end_matches('/').to_owned(),
        })
    }
}

impl SpillStore for DirSpill {
    type Error = io::Error;

    fn write(&mut self, name: &SpillName, text: &Redacted) -> io::Result<SpillRef> {
        let path = self.dir.join(name.as_str());
        // A name already used is an error: create_new never replaces a file.
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(text.as_str().as_bytes())?;
        file.sync_all()?;
        Ok(SpillRef {
            path: format!("{}/{}", self.shown, name.as_str()),
            bytes: u64::try_from(text.len()).unwrap_or(u64::MAX),
        })
    }

    fn remove_all(&mut self) -> io::Result<()> {
        for item in fs::read_dir(&self.dir)? {
            let item = item?;
            if item.file_type()?.is_file() {
                fs::remove_file(item.path())?;
            }
        }
        Ok(())
    }
}
