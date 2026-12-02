//! Resolves and verifies the native worker from the application resource root.

use mundam_runtime_transport::windows::LpacHelper;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};

const RESOURCE: &str = "resources/plugin-runtime/windows-x64/mundam-worker.exe";
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const REPARSE_POINT: u32 = 0x400;

/// Resource binding passed by the desktop host to the future worker scheduler.
#[derive(Clone)]
pub struct BundledPluginWorker {
    resource_root: PathBuf,
    expected_sha256: &'static str,
}

impl BundledPluginWorker {
    /// Captures the installed resource directory without starting a worker.
    pub fn new(resource_root: PathBuf) -> Self {
        Self {
            resource_root,
            expected_sha256: option_env!("MUNDAM_WORKER_SHA256").unwrap_or_default(),
        }
    }

    /// Indicates whether this build bound an auxiliary image to the application.
    pub fn is_provisioned(&self) -> bool {
        !self.expected_sha256.is_empty()
    }

    /// Loads the bundled image and stages only the bytes verified from that read.
    ///
    /// # Errors
    /// Returns an error if the build omitted the helper, its installed contents
    /// differ from the build, or Windows cannot prepare its confinement.
    pub async fn stage(&self) -> io::Result<LpacHelper> {
        let resource_root = self.resource_root.clone();
        let expected_sha256 = self.expected_sha256;
        let image = tokio::task::spawn_blocking(move || {
            read_verified_image(&resource_root, expected_sha256)
        })
        .await
        .map_err(io::Error::other)??;
        LpacHelper::stage_verified_image(image).await
    }
}

fn read_verified_image(root: &Path, expected: &str) -> io::Result<Vec<u8>> {
    if expected.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "plugin worker omitted from this build",
        ));
    }
    if !root.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid application resource root",
        ));
    }
    let mut path = root.to_path_buf();
    for part in Path::new(RESOURCE).components() {
        path.push(part);
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_attributes() & REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "redirected plugin worker resource",
            ));
        }
    }
    let file = fs::File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || !(1..=MAX_BYTES).contains(&metadata.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid plugin worker resource",
        ));
    }
    let mut image = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut image)?;
    if image.is_empty()
        || image.len() as u64 > MAX_BYTES
        || format!("{:x}", Sha256::digest(&image)) != expected
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "plugin worker failed integrity verification",
        ));
    }
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_worker_resource_rejects_missing_and_changed_bytes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let expected = format!("{:x}", Sha256::digest(b"build fixture"));
        let path = root.path().join(RESOURCE);
        assert_eq!(
            read_verified_image(root.path(), "")
                .err()
                .ok_or("missing build")?
                .kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            read_verified_image(root.path(), &expected)
                .err()
                .ok_or("missing file")?
                .kind(),
            io::ErrorKind::NotFound
        );
        fs::create_dir_all(path.parent().ok_or("fixture parent")?)?;
        fs::write(&path, b"build fixture")?;
        assert_eq!(
            read_verified_image(root.path(), &expected)?,
            b"build fixture"
        );
        fs::write(path, b"replacement")?;
        assert_eq!(
            read_verified_image(root.path(), &expected)
                .err()
                .ok_or("untrusted file")?
                .kind(),
            io::ErrorKind::InvalidData
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "stage and compile the bundled worker before running this test"]
    async fn plugin_worker_resource_stages_the_exact_bundled_image(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use mundam_runtime_transport::Outcome;
        use std::{future, time::Duration};

        let executable = std::env::current_exe()?;
        let root = executable
            .parent()
            .and_then(Path::parent)
            .ok_or("missing Cargo profile directory")?;
        let helper = BundledPluginWorker::new(root.to_path_buf()).stage().await?;
        let component = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../sdk/plugins/v1/examples/wit-preview-check/target/wasm32-unknown-unknown/release/preview-check.component.wasm",
        ))?;
        let preview = b"RIFF....WEBP";
        let output = helper
            .run_preview(
                &component,
                preview.len() as u32,
                tokio::time::Instant::now() + Duration::from_secs(5),
                future::pending(),
                |read: mundam_runtime_transport::preview::PreviewRead| {
                    let offset = read.offset as usize;
                    future::ready(Ok(preview[offset..offset + read.length as usize].to_vec()))
                },
            )
            .await?;
        assert_eq!(output, Outcome::ComponentCompleted(*b"RIFFWEBP"));
        Ok(())
    }
}
