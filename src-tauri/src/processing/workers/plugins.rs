//! Catalog worker dispatch under the desktop lifecycle and shared processing capacity.

#[cfg(any(all(windows, target_arch = "x86_64"), macos_worker_pilot))]
use crate::core::events::DomainEvent;
#[cfg(all(windows, target_arch = "x86_64"))]
use crate::feature::plugins::{
    bundled_worker::BundledPluginWorker, preview_access::ApprovedPluginWorker,
};
use crate::{
    core::{
        AppError, AppResult,
        plugins::jobs::{
            PluginJobFinish, PluginJobIssue, PluginJobLease, PluginJobStore, PluginWorkerResult,
        },
        processing::budget::ProcessingBudget,
    },
    feature::plugins::preview_access::{MAX_LEASE_TIME, PluginPreviewAttempt},
};
use mundam_runtime_transport::Outcome;
use std::{future::Future, sync::Arc, time::Duration};
#[cfg(any(all(windows, target_arch = "x86_64"), macos_worker_pilot))]
use tokio::sync::broadcast;
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;

/// Drains persisted publications. The live bus can wake the drain but carries no work ownership.
#[cfg(any(all(windows, target_arch = "x86_64"), macos_worker_pilot))]
pub(crate) async fn reconcile_thumbnails<Enqueue>(
    mut events: broadcast::Receiver<DomainEvent>,
    shutdown: CancellationToken,
    jobs: Arc<dyn PluginJobStore>,
    mut enqueue: impl FnMut(String, String, i64) -> Enqueue,
) where
    Enqueue: Future<Output = AppResult<()>> + Send,
{
    const RECONCILE_INTERVAL: Duration = Duration::from_secs(1);
    while !shutdown.is_cancelled() {
        let step: AppResult<bool> = async {
            let Some(publication) = jobs.next_thumbnail_publication().await? else {
                return Ok(false);
            };
            if shutdown.is_cancelled() {
                return Ok(false);
            }
            enqueue(
                publication.asset_id.clone(),
                publication.file_name.clone(),
                publication.published_at_ms,
            )
            .await?;
            if shutdown.is_cancelled() {
                return Ok(false);
            }
            jobs.acknowledge_thumbnail_publication(&publication).await?;
            Ok(true)
        }
        .await;
        let retry = match step {
            Ok(true) => continue,
            Ok(false) => false,
            Err(error) => {
                tracing::warn!(%error, "Thumbnail publication remains pending for plugin workers");
                true
            }
        };
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            _ = sleep(RECONCILE_INTERVAL) => {},
            _ = wait_for_thumbnail_hint(&mut events), if !retry => {},
        }
    }
}

#[cfg(any(all(windows, target_arch = "x86_64"), macos_worker_pilot))]
async fn wait_for_thumbnail_hint(events: &mut broadcast::Receiver<DomainEvent>) {
    loop {
        match events.recv().await {
            Ok(DomainEvent::ThumbnailGenerated {
                published_at_ms: Some(_),
                ..
            })
            | Err(broadcast::error::RecvError::Lagged(_)) => return,
            Err(broadcast::error::RecvError::Closed) => std::future::pending::<()>().await,
            Ok(_) => {}
        }
    }
}

pub(crate) async fn run<Execution>(
    jobs: Arc<dyn PluginJobStore>,
    budget: Arc<ProcessingBudget>,
    shutdown: CancellationToken,
    mut execute: impl FnMut(PluginJobLease, CancellationToken) -> Execution,
) where
    Execution: Future<Output = AppResult<()>> + Send,
{
    const POLL_INTERVAL: Duration = Duration::from_secs(1);
    while !shutdown.is_cancelled() {
        let step: AppResult<bool> = async {
            if !jobs.has_due_work().await? {
                return Ok(false);
            }
            let Some(_permit) = budget.acquire_plugin(&shutdown).await else {
                return Ok(false);
            };
            if shutdown.is_cancelled() {
                return Ok(false);
            }
            let Some(lease) = jobs.claim().await? else {
                return Ok(false);
            };
            execute(lease, shutdown.child_token()).await?;
            Ok(true)
        }
        .await;
        match step {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "Plugin job dispatch step failed"),
        }
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = sleep(POLL_INTERVAL) => {},
        }
    }
}

pub(crate) fn attempt(
    lease: &PluginJobLease,
    cancellation: CancellationToken,
) -> PluginPreviewAttempt {
    PluginPreviewAttempt {
        plugin_id: lease.work.approval.plugin_id.clone(),
        worker_id: lease.work.worker_id.clone(),
        package_digest: lease.work.approval.package_digest,
        activation_epoch: lease.work.approval.activation_epoch.clone(),
        background: lease.work.approval.background,
        selected_asset_id: lease.work.asset_id.clone(),
        preview_revision: lease.work.source_revision,
        deadline: Instant::now() + MAX_LEASE_TIME,
        cancellation,
    }
}

pub(crate) async fn finish(
    service: &crate::feature::plugins::PluginService,
    jobs: &dyn PluginJobStore,
    lease: &PluginJobLease,
    outcome: AppResult<Outcome>,
    shutdown: &CancellationToken,
) -> AppResult<bool> {
    let finish = if shutdown.is_cancelled() {
        PluginJobFinish::Interrupted
    } else {
        match outcome {
            Ok(Outcome::ComponentCompleted(signature)) => {
                return service.publish_wit_preview(jobs, lease, signature).await;
            }
            Ok(Outcome::HistogramCompleted(histogram)) => {
                let result = PluginWorkerResult::ImageHistogram {
                    width: histogram.width,
                    height: histogram.height,
                    channels: Box::new(histogram.channels),
                };
                return service.publish_worker_result(jobs, lease, result).await;
            }
            Err(AppError::Forbidden(_) | AppError::NotFound(_)) => PluginJobFinish::Obsolete,
            Ok(Outcome::TimedOut | Outcome::Cancelled) | Err(AppError::Cancelled) => {
                PluginJobFinish::Retry(PluginJobIssue::TimedOut)
            }
            Ok(Outcome::FuelExhausted | Outcome::ResourceLimit) => {
                PluginJobFinish::Failed(PluginJobIssue::ResourceLimit)
            }
            Ok(Outcome::InvalidModule | Outcome::ImportsDenied | Outcome::Completed(_))
            | Err(AppError::FormatNotSupported(_)) => {
                PluginJobFinish::Failed(PluginJobIssue::InvalidWorker)
            }
            Ok(Outcome::PreviewRejected(_)) | Err(AppError::InvalidProcessingOutput) => {
                PluginJobFinish::Failed(PluginJobIssue::PreviewRejected)
            }
            Ok(Outcome::GuestTrap) => PluginJobFinish::Failed(PluginJobIssue::GuestFailure),
            Err(AppError::Database(_) | AppError::Io(_)) => {
                PluginJobFinish::Retry(PluginJobIssue::HostFailure)
            }
            Err(_) => PluginJobFinish::Failed(PluginJobIssue::HostFailure),
        }
    };
    jobs.finish(lease, finish).await
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) async fn execute_wit_preview(
    bundle: &BundledPluginWorker,
    worker: ApprovedPluginWorker,
    report_cleanup_failure: impl FnOnce(),
) -> AppResult<Outcome> {
    if !worker.abi().is_wit_preview() {
        return Err(AppError::FormatNotSupported("Plugin worker ABI".into()));
    }
    // A fresh identity prevents different attempts from sharing writable AppContainer state.
    let helper = bundle.stage().await?;
    let outcome = worker.execute_lpac(&helper).await;
    if let Err(error) = helper.close().await {
        report_cleanup_failure();
        return Err(error.into());
    }
    outcome
}
