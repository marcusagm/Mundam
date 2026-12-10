//! Catalog-scoped reservations for the host's preview worker.

use super::{derived_data::PluginPreviewRevision, preview_access::PluginPreviewApproval};
use crate::core::AppResult;
use async_trait::async_trait;
use serde::Serialize;

/// Exact package, consent and source captured from host admission.
#[derive(PartialEq, Eq)]
pub struct PluginPreviewJob {
    pub approval: PluginPreviewApproval,
    pub worker_id: String,
    pub asset_id: String,
    pub source_revision: PluginPreviewRevision,
}

/// A uniquely owned execution of a durable job.
pub struct PluginJobLease {
    pub job_id: String,
    pub lease_id: String,
    pub work: PluginPreviewJob,
}

/// Status of the exact job associated with a selected source.
pub enum PluginPreviewJobState {
    Pending,
    Succeeded,
    Failed,
}

/// Output shapes authorized by the host for the signed worker ABI.
pub enum PluginWorkerResult {
    PreviewSignature,
    ImageHistogram {
        width: u32,
        height: u32,
        channels: Box<[[u32; 256]; 3]>,
    },
}

/// Host classification of an attempt, including its validated output.
pub enum PluginJobFinish {
    Succeeded(PluginWorkerResult),
    Obsolete,
    Failed(PluginJobIssue),
    Retry(PluginJobIssue),
    Interrupted,
}

/// Stable, host-authored categories safe to expose in settings.
pub enum PluginJobIssue {
    TimedOut,
    ResourceLimit,
    InvalidWorker,
    PreviewRejected,
    GuestFailure,
    HostFailure,
}

impl PluginJobIssue {
    /// Returns the persisted diagnostic code.
    pub fn code(self) -> &'static str {
        match self {
            Self::TimedOut => "timed_out",
            Self::ResourceLimit => "resource_limit",
            Self::InvalidWorker => "invalid_worker",
            Self::PreviewRejected => "preview_rejected",
            Self::GuestFailure => "guest_failure",
            Self::HostFailure => "host_failure",
        }
    }
}

/// Registry-authorized filter passed internally to the catalog query.
#[derive(Serialize)]
pub struct PluginWorkerActivityScope {
    pub plugin_id: String,
    pub activation_epoch: String,
    pub package_digest: String,
    pub publisher_fingerprint: String,
    pub background: bool,
}

/// Application availability independent of queued job state.
#[derive(Clone, Copy)]
pub enum PluginWorkerRuntime {
    Available,
    ReferencePackage([u8; 32]),
    SafeMode,
    Unavailable,
}

impl PluginWorkerRuntime {
    /// Identifies the runtime state displayed in Settings.
    pub fn status(self) -> &'static str {
        match self {
            Self::Available | Self::ReferencePackage(_) => "available",
            Self::SafeMode => "safe_mode",
            Self::Unavailable => "unavailable",
        }
    }

    /// Determines whether the runtime can admit this exact approved package.
    pub fn allows_package(self, package_digest: &[u8; 32]) -> bool {
        match self {
            Self::Available => true,
            Self::ReferencePackage(expected) => expected == *package_digest,
            Self::SafeMode | Self::Unavailable => false,
        }
    }
}

/// Catalog aggregate with no asset, file or lease details.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginWorkerActivity {
    pub plugin_id: String,
    pub worker_id: String,
    pub queued: i64,
    pub running: i64,
    pub retrying: i64,
    pub completed: i64,
    pub failed: i64,
    pub obsolete: i64,
    pub last_issue: Option<String>,
}

/// A native image thumbnail awaiting examination by the plugin scheduler.
pub struct ThumbnailPublication {
    pub asset_id: String,
    pub file_name: String,
    pub published_at_ms: i64,
}

/// Catalog storage for idempotent enqueue, bounded recovery and atomic completion.
#[async_trait]
pub trait PluginJobStore: Send + Sync {
    /// Reads one job within the host-resolved package, approval and thumbnail scope.
    async fn preview_state(
        &self,
        work: &PluginPreviewJob,
        include_background: bool,
    ) -> AppResult<Option<PluginPreviewJobState>>;

    /// Summarizes jobs for the registry-authorized scopes in one catalog snapshot.
    /// # Errors
    /// Propagates catalog and scope serialization failures.
    async fn activity(
        &self,
        scopes: &[PluginWorkerActivityScope],
    ) -> AppResult<Vec<PluginWorkerActivity>>;

    /// Reads the oldest undecided thumbnail publication.
    /// # Errors
    /// Propagates catalog read failures.
    async fn next_thumbnail_publication(&self) -> AppResult<Option<ThumbnailPublication>>;

    /// Acknowledges only the exact publication handled, preserving any replacement.
    /// # Errors
    /// Propagates catalog write failures so the publication remains replayable.
    async fn acknowledge_thumbnail_publication(
        &self,
        publication: &ThumbnailPublication,
    ) -> AppResult<()>;

    /// Enqueues an approved job or returns the existing identity. Stale or purged publications return `None`.
    /// # Errors
    /// Propagates catalog read or transaction failures.
    async fn enqueue(
        &self,
        work: &PluginPreviewJob,
        published_at_ms: Option<i64>,
    ) -> AppResult<Option<String>>;

    /// Determines whether the consumer should acquire shared processing capacity.
    /// # Errors
    /// Propagates catalog read failures.
    async fn has_due_work(&self) -> AppResult<bool>;

    /// Claims one due job and retires expired final attempts in the same transaction.
    /// # Errors
    /// Propagates catalog read or transaction failures.
    async fn claim(&self) -> AppResult<Option<PluginJobLease>>;

    /// Fences completion by lease and source. A successful result and its receipt are atomic.
    /// Success requires the caller to hold the registry's approval guard until commit.
    /// # Errors
    /// Propagates catalog read or transaction failures.
    async fn finish(&self, lease: &PluginJobLease, finish: PluginJobFinish) -> AppResult<bool>;
}
