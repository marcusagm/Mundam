//! Keeps import directories anchored across the catalog transaction and recovery.
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
pub(super) mod windows;

use crate::core::{library::FileIdentity, AppError, AppResult};
#[cfg(target_os = "macos")]
use macos as platform;
use std::path::Path;
#[cfg(windows)]
use windows as platform;

/// Native identities recorded before the first move and checked on recovery.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(crate) struct ImportParents {
    pub source: FileIdentity,
    pub destination: FileIdentity,
}

/// The selected parents and the native handles available on the platform.
pub(crate) struct ImportDirectories {
    pub parents: ImportParents,
    #[cfg(any(windows, target_os = "macos"))]
    native: std::sync::Arc<platform::Directories>,
}

impl ImportDirectories {
    /// Confirms that a catalog destination can be anchored before preparing any bytes.
    ///
    /// # Errors
    /// Rejects unexpected identities, redirects and unsupported volumes.
    #[cfg(target_os = "macos")]
    pub(crate) async fn verify_destination(path: &Path, expected: &FileIdentity) -> AppResult<()> {
        let path = path.to_path_buf();
        let expected = expected.clone();
        tokio::task::spawn_blocking(move || {
            platform::Directories::verify_destination(&path, &expected)
        })
        .await
        .map_err(|error| AppError::Internal(error.to_string()))??;
        Ok(())
    }

    /// Opens the two directories and holds their native handles where supported.
    ///
    /// # Errors
    /// Returns invalid paths, redirected directories, conflicts or native IO failures.
    pub(crate) async fn open(source: &Path, destination: &Path) -> AppResult<Self> {
        let source_parent = parent(source)?;
        let destination_parent = parent(destination)?;
        #[cfg(any(windows, target_os = "macos"))]
        {
            let source_parent = source_parent.to_path_buf();
            let destination_parent = destination_parent.to_path_buf();
            let native = tokio::task::spawn_blocking(move || {
                platform::Directories::open(&source_parent, &destination_parent)
            })
            .await
            .map_err(|error| AppError::Internal(error.to_string()))??;
            let parents = native.identities()?;
            Ok(Self {
                parents,
                native: std::sync::Arc::new(native),
            })
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            Ok(Self {
                parents: ImportParents {
                    source: super::identity::read(source_parent).await?,
                    destination: super::identity::read(destination_parent).await?,
                },
            })
        }
    }

    /// Moves the verified source entry to the selected directory without overwriting an entry.
    ///
    /// # Errors
    /// Returns identity changes, destination conflicts and native IO failures.
    pub(crate) async fn move_file(
        &self,
        source: &Path,
        destination: &Path,
        expected: &FileIdentity,
        reverse: bool,
    ) -> AppResult<()> {
        #[cfg(any(windows, target_os = "macos"))]
        {
            let source = source.file_name().ok_or_else(invalid_path)?.to_os_string();
            let destination = destination
                .file_name()
                .ok_or_else(invalid_path)?
                .to_os_string();
            let native = self.native.clone();
            let expected = expected.clone();
            tokio::task::spawn_blocking(move || {
                native.move_file(&source, &destination, &expected, reverse)
            })
            .await
            .map_err(|error| AppError::Internal(error.to_string()))??;
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let (source_parent, destination_parent) = if reverse {
                (&self.parents.destination, &self.parents.source)
            } else {
                (&self.parents.source, &self.parents.destination)
            };
            if &super::identity::read(parent(source)?).await? != source_parent
                || &super::identity::read(parent(destination)?).await? != destination_parent
                || &super::identity::read(source).await? != expected
            {
                return Err(AppError::ValidationFailed(
                    "Import move paths changed".into(),
                ));
            }
            super::exclusive_move::move_path(source, destination).await?;
        }
        Ok(())
    }
}

fn parent(path: &Path) -> AppResult<&Path> {
    if !path.is_absolute() {
        return Err(invalid_path());
    }
    path.parent()
        .filter(|_| path.file_name().is_some())
        .ok_or_else(invalid_path)
}

fn invalid_path() -> AppError {
    AppError::ValidationFailed("Import moves require absolute file paths".into())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn import_move_pins_ancestors_and_never_replaces_a_destination(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let storage = tempfile::tempdir()?;
        let ancestor = storage.path().join("ancestor");
        let nested = ancestor.join("nested");
        tokio::fs::create_dir_all(&nested).await?;
        let prepared = storage.path().join("prepared");
        let target = nested.join("cover.png");
        let renamed = storage.path().join("renamed");
        tokio::fs::write(&prepared, b"staged content").await?;
        tokio::fs::write(&target, b"original content").await?;
        let identity = super::super::identity::read(&prepared).await?;
        let guard = ImportDirectories::open(&prepared, &target).await?;
        assert!(tokio::fs::rename(&ancestor, &renamed).await.is_err());
        assert!(guard
            .move_file(&prepared, &target, &identity, false)
            .await
            .is_err());
        assert_eq!(tokio::fs::read(&target).await?, b"original content");
        assert_eq!(tokio::fs::read(&prepared).await?, b"staged content");
        let free_target = nested.join("success.png");
        guard
            .move_file(&prepared, &free_target, &identity, false)
            .await?;
        assert_eq!(tokio::fs::read(&free_target).await?, b"staged content");
        drop(guard);
        tokio::fs::rename(&ancestor, &renamed).await?;
        assert_eq!(
            tokio::fs::read(renamed.join("nested/success.png")).await?,
            b"staged content"
        );
        Ok(())
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[tokio::test]
    async fn import_move_refuses_redirected_parents_and_preserves_existing_entries() -> AppResult<()>
    {
        let storage = tempfile::tempdir()?;
        let source = storage.path().join("prepared");
        let parent = storage.path().join("folder");
        let previous_parent = storage.path().join("moved");
        let outside = storage.path().join("outside");
        tokio::fs::create_dir(&parent).await?;
        tokio::fs::create_dir(&outside).await?;
        let destination = parent.join("capa-acento-é.png");
        tokio::fs::write(&source, b"prepared content").await?;
        let identity = super::super::identity::read(&source).await?;
        let guard = ImportDirectories::open(&source, &destination).await?;

        tokio::fs::rename(&parent, &previous_parent).await?;
        symlink(&outside, &parent)?;
        assert!(ImportDirectories::open(&source, &destination)
            .await
            .is_err());
        assert!(guard
            .move_file(&source, &destination, &identity, false)
            .await
            .is_err());
        assert!(!outside.join("capa-acento-é.png").exists());
        assert!(!previous_parent.join("capa-acento-é.png").exists());
        assert_eq!(tokio::fs::read(&source).await?, b"prepared content");

        tokio::fs::remove_file(&parent).await?;
        tokio::fs::rename(&previous_parent, &parent).await?;
        tokio::fs::write(&destination, b"existing content").await?;
        assert!(guard
            .move_file(&source, &destination, &identity, false)
            .await
            .is_err());
        assert_eq!(tokio::fs::read(&destination).await?, b"existing content");
        tokio::fs::remove_file(&destination).await?;
        guard
            .move_file(&source, &destination, &identity, false)
            .await?;
        assert_eq!(tokio::fs::read(&destination).await?, b"prepared content");
        assert!(!source.exists());
        guard
            .move_file(&destination, &source, &identity, true)
            .await?;
        assert_eq!(tokio::fs::read(&source).await?, b"prepared content");
        assert!(!destination.exists());
        Ok(())
    }
}
