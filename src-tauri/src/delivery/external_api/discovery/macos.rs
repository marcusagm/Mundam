//! Locks discovery within the macOS profile before publishing a descriptor.

use super::{competing_publisher, LOCK_NAME};
use crate::core::{AppError, AppResult};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
};

/// Keeps a process-owned lock on a fixed file so a new instance can reclaim stale discovery.
///
/// # Errors
/// Rejects a compromised profile or lock path, a competing publisher, and filesystem failures.
pub(super) fn lock_profile(directory: &Path) -> AppResult<File> {
    // SAFETY: geteuid has no arguments and reads the effective identity of this process.
    let owner = unsafe { libc::geteuid() };
    let profile = fs::symlink_metadata(directory)?;
    if !profile.is_dir() || profile.uid() != owner || profile.mode() & 0o022 != 0 {
        return Err(AppError::Forbidden(
            "The import discovery profile is not controlled by the current user".into(),
        ));
    }

    // Retain the path after shutdown so every instance locks the same inode.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(directory.join(LOCK_NAME))?;
    let metadata = lock.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != owner
        || metadata.nlink() != 1
        || metadata.mode() & 0o077 != 0
    {
        return Err(AppError::Forbidden(
            "The import discovery lock is not private to the current user".into(),
        ));
    }

    // SAFETY: the open file owns this descriptor for the duration of flock and the lock.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(lock);
    }
    let error = io::Error::last_os_error();
    if error.kind() == ErrorKind::WouldBlock {
        return Err(competing_publisher());
    }
    Err(error.into())
}
