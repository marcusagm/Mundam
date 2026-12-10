//! Connects a signed Inspector result binding to its scoped catalog cache and queue.

use super::{inspector::verify_approved_package, PluginService};
use crate::core::{
    plugins::{
        asset_data::PluginSectionTarget,
        derived_data::{
            PluginDerivedDataLedger, PluginDerivedResultKey, IMAGE_HISTOGRAM_RESULT_ID,
            IMAGE_HISTOGRAM_SCHEMA_VERSION,
        },
        inspector::{PluginHistogram, PluginHistogramState},
        jobs::{PluginJobStore, PluginPreviewJob, PluginPreviewJobState, PluginWorkerRuntime},
        preview_access::PluginPreviewApproval,
    },
    AppError, AppResult,
};
use mundam_plugin_sdk::{InspectorResult, Permission, WorkerAbi};
use serde_json::{Map, Value};

impl PluginService {
    /// Reads or explicitly requests the histogram for one approved section and current thumbnail.
    /// # Errors
    /// Rejects stale, undeclared or revoked bindings and propagates catalog failures.
    pub async fn inspector_histogram(
        &self,
        ledger: &dyn PluginDerivedDataLedger,
        jobs: &dyn PluginJobStore,
        target: PluginSectionTarget,
        runtime: PluginWorkerRuntime,
        calculate: bool,
    ) -> AppResult<PluginHistogramState> {
        let executor = self
            .executor
            .filter(|_| !self.safe_mode)
            .ok_or_else(unapproved)?;
        let catalog_id = ledger.plugin_catalog_id().await?;
        let approval = self
            .registry
            .lock_approved_package(&catalog_id, &target.plugin_id)
            .await?
            .ok_or_else(unapproved)?;
        let api_version = self.api_version.clone();
        let section_id = target.section_id;
        let package_revision = target.package_revision;
        let (approval, worker_id) = tokio::task::spawn_blocking(move || {
            let package = approval.package();
            if package.revision() != package_revision
                || [
                    Permission::SelectionRead,
                    Permission::OwnDataRead,
                    Permission::AssetPreviewRead,
                ]
                .iter()
                .any(|permission| !package.permissions.contains(permission))
            {
                return Err(unapproved());
            }
            let verified = verify_approved_package(package, executor, &api_version)?;
            let manifest = verified.manifest().manifest();
            let worker_id = manifest
                .worker
                .as_ref()
                .filter(|worker| {
                    worker.abi == WorkerAbi::WitImageHistogramV1
                        && verified.worker_module().is_some()
                })
                .ok_or_else(unapproved)?
                .id
                .clone();
            if !manifest
                .contributes
                .inspector_sections
                .iter()
                .any(|section| {
                    section.id == section_id
                        && section.result == Some(InspectorResult::ImageHistogram)
                })
            {
                return Err(unapproved());
            }
            Ok((approval, worker_id))
        })
        .await
        .map_err(|_| AppError::Internal("Histogram verification task failed".into()))??;

        let Some(artifact) = ledger
            .plugin_preview_artifact(&target.asset_id)
            .await?
            .filter(|artifact| artifact.family.eq_ignore_ascii_case("IMAGE"))
        else {
            return Ok(PluginHistogramState::NeedsPreview);
        };
        let package = approval.package();
        let key = PluginDerivedResultKey {
            asset_id: target.asset_id.clone(),
            plugin_id: package.id.clone(),
            publisher_fingerprint: package.publisher.fingerprint,
            result_id: IMAGE_HISTOGRAM_RESULT_ID.into(),
            package_digest: package.digest,
            schema_version: IMAGE_HISTOGRAM_SCHEMA_VERSION,
        };
        if let Some(value) = ledger
            .read_plugin_derived_result(&key, artifact.source.revision)
            .await?
        {
            return histogram_state(value);
        }
        if !runtime.allows_package(&package.digest) {
            return Ok(PluginHistogramState::RuntimeUnavailable);
        }
        let work = PluginPreviewJob {
            approval: PluginPreviewApproval {
                catalog_id,
                plugin_id: key.plugin_id.clone(),
                publisher_fingerprint: key.publisher_fingerprint,
                package_digest: key.package_digest,
                activation_epoch: package.activation_epoch.clone(),
                background: false,
            },
            worker_id,
            asset_id: target.asset_id,
            source_revision: artifact.source.revision,
        };
        let include_background = matches!(runtime, PluginWorkerRuntime::Available)
            && package
                .permissions
                .contains(&Permission::ThumbnailPublishedWorker);
        match jobs.preview_state(&work, include_background).await? {
            Some(PluginPreviewJobState::Pending) => Ok(PluginHistogramState::Pending),
            Some(PluginPreviewJobState::Failed) => Ok(PluginHistogramState::Failed),
            Some(PluginPreviewJobState::Succeeded) => {
                // Job completion can commit between the cache and status reads.
                match ledger
                    .read_plugin_derived_result(&key, artifact.source.revision)
                    .await?
                {
                    Some(value) => histogram_state(value),
                    None => Ok(PluginHistogramState::NeedsPreview),
                }
            }
            None if calculate => match jobs.enqueue(&work, None).await? {
                Some(_) => Ok(PluginHistogramState::Pending),
                None => Ok(PluginHistogramState::NeedsPreview),
            },
            None => Ok(PluginHistogramState::ReadyToCalculate),
        }
    }
}

fn unapproved() -> AppError {
    AppError::Forbidden("Plugin Inspector histogram is not approved".into())
}

fn histogram_state(value: Map<String, Value>) -> AppResult<PluginHistogramState> {
    let invalid = || AppError::Internal("Invalid stored plugin histogram".into());
    let data: PluginHistogram =
        serde_json::from_value(Value::Object(value)).map_err(|_| invalid())?;
    if !data.is_valid() {
        return Err(invalid());
    }
    Ok(PluginHistogramState::Available { data })
}
