//! Test-only helpers, compiled with `--features devtools`. This file holds the crate's only `unsafe` code.
//! Without the feature the kill points never fire and "plain fsync" is the same full flush as the default.

#[cfg(feature = "devtools")]
pub fn die_now() {
    // kill -9 on ourselves: the crash a kill-point test needs
    unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
}

#[cfg(not(feature = "devtools"))]
pub fn die_now() {}

#[cfg(feature = "devtools")]
pub fn plain_fsync(f: &std::fs::File) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    if unsafe { libc::fsync(f.as_raw_fd()) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(feature = "devtools"))]
pub fn plain_fsync(f: &std::fs::File) -> std::io::Result<()> {
    f.sync_all()
}
