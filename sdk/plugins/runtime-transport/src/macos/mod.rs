//! Verified macOS transport for qualification with an approved, signed helper.

mod identity;
mod launch;

/// Low-level controls used by the disposable native boundary suite.
#[doc(hidden)]
pub mod qualification {
    pub use super::launch::{
        NativeChild, STATELESS_APPROVED, STATELESS_PROFILE, STATELESS_READY,
        launch_stateless_verified, launch_verified, spawn, spawn_stateless,
    };
}

use crate::{
    MAX_MODULE_BYTES, Outcome,
    preview::{self, PreviewBroker, PreviewBudget, PreviewMode},
};
use std::{future, future::Future, io, path::PathBuf, time::Duration};
use tokio::time::{Instant, sleep_until};

const MAX_WALL_TIME: Duration = Duration::from_secs(5);

/// Verified bundle executable and its independently recorded signing identity.
///
/// This transport qualifies process identity and lifecycle. The helper's writable
/// container still requires a separate isolation policy before release use.
pub struct VerifiedHelper {
    executable: PathBuf,
    cdhash: String,
    stateless_qualification: bool,
}

impl VerifiedHelper {
    /// Binds the host-selected executable to a CDHash from the signing step.
    ///
    /// # Errors
    /// Rejects relative paths and malformed CDHashes.
    pub fn new(executable: PathBuf, cdhash: String) -> io::Result<Self> {
        if !executable.is_absolute() || !identity::valid_cdhash(&cdhash) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid helper configuration",
            ));
        }
        Ok(Self {
            executable,
            cdhash,
            stateless_qualification: false,
        })
    }

    /// Selects the deny-by-default launcher for the stateless local qualification bundle.
    ///
    /// # Errors
    /// Rejects relative paths and malformed CDHashes.
    pub fn stateless_qualification(executable: PathBuf, cdhash: String) -> io::Result<Self> {
        let mut helper = Self::new(executable, cdhash)?;
        helper.stateless_qualification = true;
        Ok(helper)
    }

    /// Exchanges one approved preview request after verifying the suspended child.
    ///
    /// # Errors
    /// Rejects invalid framing, failed identity checks, broker failures and unsuccessful exits.
    pub async fn run_preview(
        &self,
        module: &[u8],
        byte_count: u32,
        mode: PreviewMode,
        deadline: Instant,
        cancellation: impl Future<Output = ()>,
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
        tokio::pin!(cancellation);
        tokio::select! {
            biased;
            _ = &mut cancellation => return Ok(Outcome::Cancelled),
            _ = sleep_until(deadline) => return Ok(Outcome::TimedOut),
            _ = future::ready(()) => {}
        }
        let executable = self.executable.clone();
        let cdhash = self.cdhash.clone();
        let launch = if self.stateless_qualification {
            launch::launch_stateless_verified
        } else {
            launch::launch_verified
        };
        let (mut child, mut stream) =
            tokio::task::spawn_blocking(move || launch(&executable, &[], &cdhash))
                .await
                .map_err(io::Error::other)??;

        let outcome = tokio::select! {
            biased;
            _ = &mut cancellation => Ok(Outcome::Cancelled),
            _ = sleep_until(deadline) => Ok(Outcome::TimedOut),
            response = async {
                let (output, input) = stream.split();
                let outcome = preview::exchange(input, output, module, byte_count, mode, broker).await?;
                let exit = child.wait().await?;
                if !exit.status.success() {
                    return Err(io::Error::other(format!("macOS helper exited with {}", exit.status)));
                }
                Ok(outcome)
            } => response,
        };
        tokio::task::spawn_blocking(move || child.stop())
            .await
            .map_err(io::Error::other)??;
        outcome
    }
}
