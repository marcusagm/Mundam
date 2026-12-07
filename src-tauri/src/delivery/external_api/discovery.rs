//! Publishes the bound endpoint under exclusive ownership in the current user's profile.
#[cfg(target_os = "macos")]
mod macos;

use crate::core::{AppError, AppResult};
use serde::Serialize;
use std::{
    fs::File,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
#[cfg(windows)]
use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};

pub(super) const FILE_NAME: &str = "import-endpoint.json";
const LOCK_NAME: &str = "import-endpoint.lock";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DiscoveryDocument<'a> {
    version: u8,
    instance_id: uuid::Uuid,
    url: &'a str,
    public_key_sha256: &'a str,
}

/// Keeps the exclusive native lock until this listener loses ownership.
pub(super) struct DiscoveryPublication {
    path: PathBuf,
    _lock: File,
}

impl DiscoveryPublication {
    /// Replaces any descriptor from a crashed instance after acquiring the lock.
    ///
    /// # Errors
    /// Rejects a competing instance and propagates profile or publication failures.
    pub(super) fn publish(directory: &Path, url: &str, public_key_sha256: &str) -> AppResult<Self> {
        let lock = lock_profile(directory)?;
        let path = directory.join(FILE_NAME);
        let document = DiscoveryDocument {
            version: 1,
            instance_id: uuid::Uuid::new_v4(),
            url,
            public_key_sha256,
        };
        let bytes =
            serde_json::to_vec(&document).map_err(|error| AppError::Internal(error.to_string()))?;
        let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        temporary.persist(&path).map_err(|failure| failure.error)?;
        Ok(Self { path, _lock: lock })
    }
}

fn competing_publisher() -> AppError {
    AppError::ValidationFailed(
        "Another Mundam instance is already publishing the local import API".into(),
    )
}

#[cfg(target_os = "macos")]
use macos::lock_profile;

#[cfg(windows)]
fn lock_profile(directory: &Path) -> AppResult<File> {
    // The kernel holds sharing mode zero until the handle or process closes.
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .share_mode(0)
        .open(directory.join(LOCK_NAME))
        .map_err(|error| {
            if error.raw_os_error() == Some(32) {
                competing_publisher()
            } else {
                error.into()
            }
        })
}

impl Drop for DiscoveryPublication {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.path) {
            if error.kind() != ErrorKind::NotFound {
                tracing::warn!(kind = ?error.kind(), "Could not remove the import discovery document");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn import_discovery_replaces_stale_file_and_prevents_competing_publishers() -> AppResult<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join(FILE_NAME);
        std::fs::write(&path, b"stale after process loss")?;
        let first =
            DiscoveryPublication::publish(directory.path(), "https://127.0.0.1:5000", "public")?;
        let published = std::fs::read(&path)?;
        assert!(
            DiscoveryPublication::publish(directory.path(), "https://127.0.0.1:5001", "other")
                .is_err()
        );
        assert_eq!(std::fs::read(&path)?, published);
        let document: Value = serde_json::from_slice(&published)
            .map_err(|error| AppError::Internal(error.to_string()))?;
        assert_eq!(document["version"], 1);
        assert_eq!(document["url"], "https://127.0.0.1:5000");
        assert_eq!(document["publicKeySha256"], "public");
        assert_eq!(document.as_object().map(|fields| fields.len()), Some(4));
        drop(first);
        assert!(!path.exists());
        let second =
            DiscoveryPublication::publish(directory.path(), "https://127.0.0.1:5001", "public")?;
        let document_after: Value = serde_json::from_slice(&std::fs::read(path)?)
            .map_err(|error| AppError::Internal(error.to_string()))?;
        assert_ne!(document_after["instanceId"], document["instanceId"]);
        drop(second);
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_discovery_keeps_files_private_and_rejects_unsafe_profile_or_lock() -> AppResult<()> {
        use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

        let directory = tempfile::tempdir()?;
        let profile = directory.path();
        let lock = profile.join(LOCK_NAME);
        let descriptor = profile.join(FILE_NAME);
        let publish = || DiscoveryPublication::publish(profile, "https://127.0.0.1:5000", "public");
        let publication = publish()?;
        assert_eq!(std::fs::metadata(&lock)?.mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&descriptor)?.mode() & 0o777, 0o600);
        drop(publication);
        assert!(!descriptor.exists());
        assert!(lock.is_file());

        std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o644))?;
        assert!(publish().is_err());
        std::fs::remove_file(&lock)?;
        let unrelated = profile.join("unrelated");
        std::fs::write(&unrelated, b"unrelated")?;
        symlink(&unrelated, &lock)?;
        assert!(publish().is_err());
        assert_eq!(std::fs::read(&unrelated)?, b"unrelated");
        std::fs::remove_file(&lock)?;

        std::fs::set_permissions(profile, std::fs::Permissions::from_mode(0o770))?;
        assert!(publish().is_err());
        assert!(!lock.exists());
        assert!(!descriptor.exists());
        Ok(())
    }
}
