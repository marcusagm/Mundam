//! Verifies the native image artifact and mediates reads within one host-admitted attempt.

use crate::core::{
    plugins::{
        derived_data::{PluginDerivedDataLedger, PluginPreviewRevision},
        jobs::{
            PluginJobFinish, PluginJobIssue, PluginJobLease, PluginJobStore, PluginPreviewJob,
            PluginWorkerActivity, PluginWorkerResult,
        },
        preview_access::{
            HeldPluginPreviewApproval, PluginPreviewApproval, PluginPreviewStorage,
            MAX_PLUGIN_PREVIEW_BYTES, MAX_PLUGIN_PREVIEW_CHUNK,
        },
        PluginRegistry,
    },
    AppError, AppResult,
};
use mundam_plugin_sdk::{Permission, WorkerAbi};
use std::{future::Future, ops::Range, sync::Arc, time::Duration};
use tokio::time::{sleep_until, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{inspector::verify_approved_package, PluginService};

pub(crate) const MAX_LEASE_TIME: Duration = Duration::from_secs(15);
const MAX_READ_CALLS: usize = 32;
const MAX_DELIVERED_BYTES: usize = MAX_PLUGIN_PREVIEW_BYTES;

/// Size and opaque handle available to an attempt's transport.
#[derive(Clone, Copy)]
pub struct PluginPreviewOffer {
    pub handle: Uuid,
    pub byte_count: usize,
}

/// The host keeps this value inside the owning attempt. A handle alone cannot look up a lease.
struct PluginPreviewLease {
    offer: PluginPreviewOffer,
    ledger: Arc<dyn PluginDerivedDataLedger>,
    asset_id: String,
    revision: PluginPreviewRevision,
    deadline: Instant,
    cancellation: CancellationToken,
    bytes: Vec<u8>,
    read_calls: usize,
    delivered_bytes: usize,
}

/// Identities and lifetime resolved by the host before admitting a worker attempt.
pub struct PluginPreviewAttempt {
    pub plugin_id: String,
    pub worker_id: String,
    pub package_digest: [u8; 32],
    pub activation_epoch: String,
    pub background: bool,
    pub selected_asset_id: String,
    pub preview_revision: PluginPreviewRevision,
    pub deadline: Instant,
    pub cancellation: CancellationToken,
}

/// Verified worker bytes paired with the preview capability from the same approval.
pub struct ApprovedPluginWorker {
    module: Vec<u8>,
    abi: WorkerAbi,
    preview: ApprovedPluginPreview,
}

impl ApprovedPluginWorker {
    /// Identifies the verified executable contract independently of the guest bytes.
    pub fn abi(&self) -> WorkerAbi {
        self.abi
    }

    /// Executes the approved reference histogram through the verified macOS helper.
    ///
    /// # Errors
    /// Rejects an unsupported ABI, stale approval or a failed transport exchange.
    #[cfg(any(
        macos_worker_pilot,
        all(test, target_os = "macos", target_arch = "aarch64")
    ))]
    pub(crate) async fn execute_macos(
        self,
        helper: &mundam_runtime_transport::macos::VerifiedHelper,
    ) -> AppResult<mundam_runtime_transport::Outcome> {
        use mundam_runtime_transport::{preview::PreviewMode, Outcome};
        if self.abi() != WorkerAbi::WitImageHistogramV1 {
            return Err(AppError::FormatNotSupported("Plugin worker ABI".into()));
        }
        let (module, mut preview) = self.admit_launch().await?;
        let byte_count = u32::try_from(preview.offer().byte_count)
            .map_err(|_| AppError::InvalidProcessingOutput)?;
        let result = helper
            .run_preview(
                &module,
                byte_count,
                PreviewMode::Histogram,
                preview.lease.deadline,
                preview.lease.cancellation.clone().cancelled_owned(),
                &mut preview,
            )
            .await;
        match result {
            Ok(outcome) => {
                if matches!(outcome, Outcome::HistogramCompleted(_)) {
                    let _approval = preview.lock_approval().await?;
                    preview.lease.revalidate_source().await?;
                }
                Ok(outcome)
            }
            Err(error) => Err(match error.downcast::<AppError>() {
                Ok(error) => error,
                Err(error) => error.into(),
            }),
        }
    }

    /// Executes this admission with the native Windows helper provisioned by the host.
    ///
    /// # Errors
    /// Rejects invalid admission state and propagates failures from the confined supervisor.
    #[cfg(windows)]
    pub async fn execute_lpac(
        self,
        helper: &mundam_runtime_transport::windows::LpacHelper,
    ) -> AppResult<mundam_runtime_transport::Outcome> {
        use mundam_runtime_transport::{preview::PreviewMode, Outcome};

        let mode = match self.abi {
            WorkerAbi::PreviewProbeV1 => PreviewMode::Core,
            WorkerAbi::WitPreviewCheckV1 => PreviewMode::Signature,
            WorkerAbi::WitImageHistogramV1 => PreviewMode::Histogram,
        };
        let (module, mut preview) = self.admit_launch().await?;
        let deadline = preview.lease.deadline;
        let cancellation = preview.lease.cancellation.clone();
        let offer = preview.offer();
        let size =
            u32::try_from(offer.byte_count).map_err(|_| AppError::InvalidProcessingOutput)?;
        let result = helper
            .run_preview_in_mode(
                &module,
                size,
                mode,
                deadline,
                cancellation.cancelled_owned(),
                &mut preview,
            )
            .await;
        match result {
            Ok(outcome) => {
                if matches!(
                    outcome,
                    Outcome::Completed(_)
                        | Outcome::ComponentCompleted(_)
                        | Outcome::HistogramCompleted(_)
                ) {
                    let _approval = preview.lock_approval().await?;
                    preview.lease.revalidate_source().await?;
                }
                Ok(outcome)
            }
            Err(error) => Err(match error.downcast::<AppError>() {
                Ok(error) => error,
                Err(error) => error.into(),
            }),
        }
    }

    /// Rechecks the approval and source at the point where the supervisor admits a launch.
    ///
    /// # Errors
    /// Rejects a revoked approval, stale publication or expired attempt.
    pub async fn admit_launch(self) -> AppResult<(Vec<u8>, ApprovedPluginPreview)> {
        let _approval = self.preview.lock_approval().await?;
        self.preview.lease.revalidate_source().await?;
        Ok((self.module, self.preview))
    }
}

/// Preview capability scoped to one worker attempt and one exact catalog approval.
pub struct ApprovedPluginPreview {
    registry: Arc<dyn PluginRegistry>,
    approval: PluginPreviewApproval,
    lease: PluginPreviewLease,
}

#[cfg(any(
    windows,
    macos_worker_pilot,
    all(test, target_os = "macos", target_arch = "aarch64")
))]
impl mundam_runtime_transport::preview::PreviewBroker for &mut ApprovedPluginPreview {
    async fn read(
        &mut self,
        request: mundam_runtime_transport::preview::PreviewRead,
    ) -> std::io::Result<Vec<u8>> {
        let handle = self.offer().handle;
        ApprovedPluginPreview::read(
            self,
            handle,
            request.offset as usize,
            request.length as usize,
        )
        .await
        .map(<[u8]>::to_vec)
        .map_err(std::io::Error::other)
    }
}

impl PluginService {
    /// Queries activity for approvals in the active catalog, including during safe mode.
    /// # Errors
    /// Propagates registry and catalog read failures.
    pub async fn worker_activity(
        &self,
        jobs: &dyn PluginJobStore,
        catalog_id: &str,
    ) -> AppResult<Vec<PluginWorkerActivity>> {
        let scopes = self.registry.worker_activity_scopes(catalog_id).await?;
        jobs.activity(&scopes).await
    }

    /// Persists one host-approved WIT preview request while the registry holds its consent.
    /// # Errors
    /// Rejects incompatible workers, missing consent, and catalog failures.
    pub async fn enqueue_wit_preview(
        &self,
        jobs: &dyn PluginJobStore,
        ledger: Arc<dyn PluginDerivedDataLedger>,
        storage: &dyn PluginPreviewStorage,
        attempt: PluginPreviewAttempt,
    ) -> AppResult<Option<String>> {
        let worker_id = attempt.worker_id.clone();
        let worker = self.prepare_signed_worker(ledger, storage, attempt).await?;
        if !worker.abi().is_wit_preview() {
            return Err(AppError::FormatNotSupported("Plugin worker ABI".into()));
        }
        let preview = &worker.preview;
        let _approval = preview.lock_approval().await?;
        jobs.enqueue(
            &PluginPreviewJob {
                approval: preview.approval.clone(),
                worker_id,
                asset_id: preview.lease.asset_id.clone(),
                source_revision: preview.lease.revision,
            },
            None,
        )
        .await
    }

    /// Fences result publication against revocation until the catalog commits.
    /// # Errors
    /// Propagates registry and catalog failures so a lease can recover the job.
    pub async fn publish_wit_preview(
        &self,
        jobs: &dyn PluginJobStore,
        lease: &PluginJobLease,
        signature: [u8; 8],
    ) -> AppResult<bool> {
        if signature != *b"RIFFWEBP" {
            self.require_activation_available()?;
            return jobs
                .finish(
                    lease,
                    PluginJobFinish::Failed(PluginJobIssue::InvalidWorker),
                )
                .await;
        }
        self.publish_worker_result(jobs, lease, PluginWorkerResult::PreviewSignature)
            .await
    }

    /// Commits the typed worker output while holding the approval for its lease.
    /// # Errors
    /// Rejects safe mode and propagates catalog or registry errors.
    pub(crate) async fn publish_worker_result(
        &self,
        jobs: &dyn PluginJobStore,
        lease: &PluginJobLease,
        result: PluginWorkerResult,
    ) -> AppResult<bool> {
        self.require_activation_available()?;
        let approval = self
            .registry
            .lock_preview_approval(&lease.work.approval)
            .await?;
        let finish = if approval.is_some() {
            PluginJobFinish::Succeeded(result)
        } else {
            PluginJobFinish::Obsolete
        };
        let committed = jobs.finish(lease, finish).await?;
        drop(approval);
        Ok(committed)
    }

    /// Binds a worker's preview to the signed package, current consent and host selection.
    ///
    /// # Errors
    /// Rejects safe mode, missing consent, invalid or incompatible packages and
    /// unavailable, modified, expired or cancelled previews.
    pub async fn prepare_signed_worker(
        &self,
        ledger: Arc<dyn PluginDerivedDataLedger>,
        storage: &dyn PluginPreviewStorage,
        attempt: PluginPreviewAttempt,
    ) -> AppResult<ApprovedPluginWorker> {
        self.require_activation_available()?;
        let deadline = attempt.deadline.min(Instant::now() + MAX_LEASE_TIME);
        let (catalog_id, locked) = within_attempt(deadline, &attempt.cancellation, async {
            let catalog_id = ledger.plugin_catalog_id().await?;
            let locked = self
                .registry
                .lock_approved_package(&catalog_id, &attempt.plugin_id)
                .await?
                .ok_or_else(preview_denied)?;
            Ok((catalog_id, locked))
        })
        .await?;
        let executor = self.executor.ok_or_else(preview_denied)?;
        let api_version = self.api_version.clone();
        let expected_digest = attempt.package_digest;
        let expected_epoch = attempt.activation_epoch;
        let background = attempt.background;
        let worker_id = attempt.worker_id;
        // Keep ownership of the approval guard until bounded verification actually exits.
        let verified = tokio::task::spawn_blocking(move || {
            let package = locked.package();
            if package.digest != expected_digest
                || package.activation_epoch.is_empty()
                || package.activation_epoch != expected_epoch
            {
                return Err(preview_denied());
            }
            let verified = verify_approved_package(package, executor, &api_version)?;
            let manifest = verified.manifest().manifest();
            let (worker, module) = match (&manifest.worker, verified.worker_module()) {
                (Some(worker), Some(module)) if worker.id == worker_id => (worker, module),
                _ => return Err(preview_denied()),
            };
            let mut required = vec![Permission::SelectionRead, Permission::AssetPreviewRead];
            if background {
                required.push(Permission::ThumbnailPublishedWorker);
            }
            if required.iter().any(|permission| {
                !package.permissions.contains(permission)
                    || !(manifest.permissions.contains(permission)
                        || manifest.optional_permissions.contains(permission))
            }) {
                return Err(preview_denied());
            }
            let approval = PluginPreviewApproval {
                catalog_id,
                plugin_id: package.id.clone(),
                publisher_fingerprint: package.publisher.fingerprint,
                package_digest: package.digest,
                activation_epoch: package.activation_epoch.clone(),
                background,
            };
            Ok((approval, module.to_vec(), worker.abi))
        })
        .await
        .map_err(|_| AppError::Internal("Plugin preview verification task failed".into()))?;
        ensure_active(deadline, &attempt.cancellation)?;
        let (approval, module, abi) = verified?;
        let lease = prepare_image_preview(
            ledger,
            storage,
            attempt.selected_asset_id,
            attempt.preview_revision,
            deadline,
            attempt.cancellation,
        )
        .await?;
        let preview = ApprovedPluginPreview {
            registry: Arc::clone(&self.registry),
            approval,
            lease,
        };
        let _approval = preview.lock_approval().await?;
        Ok(ApprovedPluginWorker {
            module,
            abi,
            preview,
        })
    }
}

impl ApprovedPluginPreview {
    /// Announces the handle and exact snapshot size without exposing its disk location.
    pub fn offer(&self) -> PluginPreviewOffer {
        self.lease.offer
    }

    /// Reads a bounded range while its original catalog approval remains active.
    ///
    /// # Errors
    /// Rejects revoked consent, stale publications, invalid requests and expired attempts.
    pub async fn read(&mut self, handle: Uuid, offset: usize, length: usize) -> AppResult<&[u8]> {
        let range = self.lease.reserve_read(handle, offset, length)?;
        let _approval = self.lock_approval().await?;
        self.lease.read_range(range).await
    }

    async fn lock_approval(&self) -> AppResult<Box<dyn HeldPluginPreviewApproval>> {
        within_attempt(self.lease.deadline, &self.lease.cancellation, async {
            self.registry
                .lock_preview_approval(&self.approval)
                .await?
                .ok_or_else(preview_denied)
        })
        .await
    }
}

async fn prepare_image_preview(
    ledger: Arc<dyn PluginDerivedDataLedger>,
    storage: &dyn PluginPreviewStorage,
    asset_id: String,
    revision: PluginPreviewRevision,
    attempt_deadline: Instant,
    cancellation: CancellationToken,
) -> AppResult<PluginPreviewLease> {
    let deadline = attempt_deadline.min(Instant::now() + MAX_LEASE_TIME);
    let bytes = within_attempt(
        deadline,
        &cancellation,
        verified_bytes(ledger.as_ref(), storage, &asset_id, revision),
    )
    .await?;
    Ok(PluginPreviewLease {
        offer: PluginPreviewOffer {
            handle: Uuid::new_v4(),
            byte_count: bytes.len(),
        },
        ledger,
        asset_id,
        revision,
        deadline,
        cancellation,
        bytes,
        read_calls: 0,
        delivered_bytes: 0,
    })
}

impl PluginPreviewLease {
    #[cfg(test)]
    fn offer(&self) -> PluginPreviewOffer {
        self.offer
    }

    #[cfg(test)]
    async fn read(&mut self, handle: Uuid, offset: usize, length: usize) -> AppResult<&[u8]> {
        let range = self.reserve_read(handle, offset, length)?;
        self.read_range(range).await
    }

    fn reserve_read(
        &mut self,
        handle: Uuid,
        offset: usize,
        length: usize,
    ) -> AppResult<Range<usize>> {
        ensure_active(self.deadline, &self.cancellation)?;
        if self.read_calls >= MAX_READ_CALLS {
            return Err(AppError::Forbidden(
                "Plugin preview read budget exhausted".into(),
            ));
        }
        self.read_calls += 1;
        if self.offer.handle != handle {
            return Err(AppError::Forbidden(
                "Unknown preview handle in this attempt".into(),
            ));
        }
        let end = offset
            .checked_add(length)
            .filter(|&end| end <= self.bytes.len())
            .filter(|_| (1..=MAX_PLUGIN_PREVIEW_CHUNK).contains(&length))
            .ok_or_else(|| AppError::ValidationFailed("Invalid plugin preview range".into()))?;
        if self.delivered_bytes + length > MAX_DELIVERED_BYTES {
            return Err(AppError::Forbidden(
                "Plugin preview read budget exhausted".into(),
            ));
        }
        Ok(offset..end)
    }

    async fn read_range(&mut self, range: Range<usize>) -> AppResult<&[u8]> {
        self.revalidate_source().await?;
        self.delivered_bytes += range.len();
        Ok(&self.bytes[range])
    }

    async fn revalidate_source(&self) -> AppResult<()> {
        within_attempt(
            self.deadline,
            &self.cancellation,
            ensure_current(self.ledger.as_ref(), &self.asset_id, self.revision),
        )
        .await
    }
}

async fn verified_bytes(
    ledger: &dyn PluginDerivedDataLedger,
    storage: &dyn PluginPreviewStorage,
    asset_id: &str,
    revision: PluginPreviewRevision,
) -> AppResult<Vec<u8>> {
    let artifact = ledger
        .plugin_preview_artifact(asset_id)
        .await?
        .filter(|artifact| artifact.source.revision == revision)
        .ok_or_else(missing_preview)?;
    if !artifact.family.eq_ignore_ascii_case("IMAGE") {
        return Err(AppError::FormatNotSupported("Plugin image preview".into()));
    }
    if artifact.file_name.split_once('.').map(|(owner, _)| owner) != Some(asset_id) {
        return Err(AppError::InvalidProcessingOutput);
    }
    let bytes = storage.read_thumbnail(&artifact.file_name).await?;
    if bytes.len() > MAX_PLUGIN_PREVIEW_BYTES
        || !bytes.starts_with(b"RIFF")
        || bytes.get(8..12) != Some(b"WEBP")
        || blake3::hash(&bytes).as_bytes() != &artifact.source.content_digest
    {
        return Err(AppError::InvalidProcessingOutput);
    }
    ensure_current(ledger, asset_id, revision).await?;
    Ok(bytes)
}

async fn ensure_current(
    ledger: &dyn PluginDerivedDataLedger,
    asset_id: &str,
    revision: PluginPreviewRevision,
) -> AppResult<()> {
    ledger
        .plugin_preview_artifact(asset_id)
        .await?
        .filter(|artifact| {
            artifact.source.revision == revision && artifact.family.eq_ignore_ascii_case("IMAGE")
        })
        .map(|_| ())
        .ok_or_else(missing_preview)
}

fn missing_preview() -> AppError {
    AppError::NotFound("Current plugin preview".into())
}

fn preview_denied() -> AppError {
    AppError::Forbidden("Plugin preview permission is not active".into())
}

async fn within_attempt<T>(
    deadline: Instant,
    cancellation: &CancellationToken,
    operation: impl Future<Output = AppResult<T>>,
) -> AppResult<T> {
    ensure_active(deadline, cancellation)?;
    let value = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(AppError::Cancelled),
        _ = sleep_until(deadline) => return Err(AppError::Cancelled),
        result = operation => result?,
    };
    ensure_active(deadline, cancellation)?;
    Ok(value)
}

fn ensure_active(deadline: Instant, cancellation: &CancellationToken) -> AppResult<()> {
    if cancellation.is_cancelled() || Instant::now() >= deadline {
        return Err(AppError::Cancelled);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
