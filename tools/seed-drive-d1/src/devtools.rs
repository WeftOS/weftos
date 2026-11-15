//! Test-only helpers, compiled with `--features devtools`. This file holds the crate's only raw libc FFI.
//! Without the feature the kill points never fire and "plain fsync" is the same full flush as the default.

#[cfg(all(feature = "devtools", windows))]
pub fn die_now() {
    // no SIGKILL on Windows: abort() ends the process at once with no destructors and no flushing, the same crash for a
    // kill-point test (the std call, so no unsafe code and no libc)
    std::process::abort();
}

#[cfg(all(feature = "devtools", unix))]
pub fn die_now() {
    // kill -9 on ourselves: the crash a kill-point test needs
    unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
}

#[cfg(not(feature = "devtools"))]
pub fn die_now() {}

/// The `devtools` plain fsync is the libc call; without libc (Windows) it is the same flush as the default (FlushFileBuffers).
#[cfg(all(feature = "devtools", not(unix)))]
pub fn plain_fsync(f: &std::fs::File) -> std::io::Result<()> {
    f.sync_all()
}

#[cfg(all(feature = "devtools", unix))]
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
