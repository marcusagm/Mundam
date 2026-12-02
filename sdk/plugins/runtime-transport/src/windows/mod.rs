//! Native Windows confinement and lifecycle for a host-provisioned helper.

mod identity;
mod launch;

/// Controls used by the disposable Windows boundary suite.
#[doc(hidden)]
pub mod qualification {
    pub use super::identity::{Profile, grant_fixture_read};
    pub use super::launch::{Container, FixtureExit, run};
}

use crate::{
    MAX_MODULE_BYTES, Outcome,
    preview::{self, PreviewBroker, PreviewBudget, PreviewMode},
};
use identity::Profile;
use launch::Container;
use std::{future::Future, io, path::PathBuf, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::{
    fs::File,
    time::{Instant, sleep, sleep_until},
};

const MAX_WALL_TIME: Duration = Duration::from_secs(5);

/// A host-staged executable with a scoped LPAC identity and working directory.
#[derive(Clone)]
pub struct LpacHelper(Arc<Installation>);

struct Installation {
    profile: Profile,
    directory: TempDir,
    helper: PathBuf,
}

impl LpacHelper {
    /// Copies the trusted application helper to a private staging directory.
    ///
    /// The caller resolves the executable from trusted application resources.
    /// Package data must never supply the path.
    ///
    /// # Errors
    /// Returns an error if the executable, AppContainer or staging ACL cannot be prepared.
    pub async fn stage(trusted_helper: PathBuf) -> io::Result<Self> {
        if !trusted_helper.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid trusted helper path",
            ));
        }
        Self::stage_with(move |destination| {
            if !trusted_helper.symlink_metadata()?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "helper must be a regular file",
                ));
            }
            std::fs::copy(trusted_helper, destination)?;
            Ok(())
        })
        .await
    }

    /// Stages the exact bytes verified by the caller's application resource policy.
    ///
    /// # Errors
    /// Returns an error if the AppContainer, staging directory or executable cannot be prepared.
    pub async fn stage_verified_image(image: Vec<u8>) -> io::Result<Self> {
        Self::stage_with(move |destination| std::fs::write(destination, image)).await
    }

    async fn stage_with(
        write: impl FnOnce(&std::path::Path) -> io::Result<()> + Send + 'static,
    ) -> io::Result<Self> {
        blocking(move || {
            let directory = tempfile::Builder::new().prefix("mundam-lpac-").tempdir()?;
            let name = directory
                .path()
                .file_name()
                .ok_or_else(|| io::Error::other("invalid helper staging directory"))?;
            let profile = Profile::create(name)?;
            profile.allow_read_execute(directory.path())?;
            let helper = directory.path().join("mundam-worker.exe");
            write(&helper)?;
            profile.allow_read_execute(&helper)?;
            Ok(Self(Arc::new(Installation {
                profile,
                directory,
                helper,
            })))
        })
        .await
    }

    /// Releases the temporary profile and executable after the final supervised attempt.
    ///
    /// # Errors
    /// Reports any remaining owner or a native cleanup failure.
    pub async fn close(self) -> io::Result<()> {
        let installation = Arc::into_inner(self.0)
            .ok_or_else(|| io::Error::other("LPAC helper is still in use"))?;
        blocking(move || {
            let profile_cleanup = installation.profile.clean();
            let directory_cleanup = installation.directory.close();
            profile_cleanup.and(directory_cleanup)
        })
        .await
    }

    /// Runs one attempt under LPAC and reaps the process before returning.
    ///
    /// # Errors
    /// Rejects invalid inputs, native launch failures, pipe errors and unsuccessful exits.
    pub async fn run_preview(
        &self,
        module: &[u8],
        byte_count: u32,
        deadline: Instant,
        cancel: impl Future<Output = ()>,
        broker: impl PreviewBroker,
    ) -> io::Result<Outcome> {
        self.run_preview_in_mode(
            module,
            byte_count,
            PreviewMode::for_module(module),
            deadline,
            cancel,
            broker,
        )
        .await
    }

    /// Runs a brokered worker with the response shape selected from its signed ABI.
    /// # Errors
    /// Rejects invalid framing, mismatched results and failures to launch or reap the worker.
    pub async fn run_preview_in_mode(
        &self,
        module: &[u8],
        byte_count: u32,
        mode: PreviewMode,
        deadline: Instant,
        cancel: impl Future<Output = ()>,
        broker: impl PreviewBroker,
    ) -> io::Result<Outcome> {
        PreviewBudget::new(byte_count)?;
        if module.len() > MAX_MODULE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "oversized module",
            ));
        }
        let deadline = deadline.min(Instant::now() + MAX_WALL_TIME);
        tokio::pin!(cancel);
        // No process is created for an attempt that has already been stopped.
        tokio::select! {
            biased;
            _ = &mut cancel => return Ok(Outcome::Cancelled),
            _ = sleep_until(deadline) => return Ok(Outcome::TimedOut),
            _ = std::future::ready(()) => {}
        }
        let installation = Arc::clone(&self.0);
        let (process, input, output, installation) = blocking(move || {
            let (process, input, output) = launch::launch(
                &installation.profile,
                Container::Limited,
                &installation.helper,
                installation.directory.path(),
                &[],
            )?;
            Ok((process, input, output, installation))
        })
        .await?;
        let result = tokio::select! {
            biased;
            _ = &mut cancel => Ok(Outcome::Cancelled),
            _ = sleep_until(deadline) => Ok(Outcome::TimedOut),
            result = async {
                let outcome = preview::exchange(File::from_std(input), File::from_std(output), module, byte_count, mode, broker).await?;
                loop {
                    match process.try_wait()? {
                        Some(0) => return Ok(outcome),
                        Some(status) => return Err(io::Error::other(format!("LPAC helper exited with {status:#010x}"))),
                        None => sleep(Duration::from_millis(10)).await,
                    }
                }
            } => result,
        };
        blocking(move || {
            process.reap()?;
            drop(installation);
            result
        })
        .await
    }
}

async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(task)
        .await
        .map_err(io::Error::other)?
}
