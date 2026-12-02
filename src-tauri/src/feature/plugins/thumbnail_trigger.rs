//! Matches committed thumbnail publications to the exact background consent and signed worker.

use super::{inspector::verify_approved_package, PluginService};
use crate::core::{
    plugins::{
        derived_data::PluginDerivedDataLedger,
        jobs::{PluginJobStore, PluginPreviewJob},
        preview_access::PluginPreviewApproval,
    },
    AppError, AppResult,
};
use mundam_plugin_sdk::Permission;
use tokio_util::sync::CancellationToken;

impl PluginService {
    /// Enqueues workers for one native publication, deduplicated by the catalog's source identity.
    /// # Errors
    /// Returns registry and catalog failures. Invalid packages and stale publications are skipped.
    pub async fn enqueue_thumbnail_publication(
        &self,
        jobs: &dyn PluginJobStore,
        ledger: &dyn PluginDerivedDataLedger,
        asset_id: &str,
        path: &str,
        published_at_ms: i64,
        shutdown: &CancellationToken,
    ) -> AppResult<()> {
        let Some(executor) = self
            .executor
            .filter(|_| !self.safe_mode && !shutdown.is_cancelled())
        else {
            return Ok(());
        };
        let catalog_id = ledger.plugin_catalog_id().await?;
        let candidates = self
            .registry
            .background_thumbnail_activations(&catalog_id, published_at_ms)
            .await?;
        if candidates.is_empty() {
            return Ok(());
        }
        let Some(artifact) = ledger
            .plugin_preview_artifact(asset_id)
            .await?
            .filter(|artifact| {
                artifact.file_name == path && artifact.family.eq_ignore_ascii_case("IMAGE")
            })
        else {
            return Ok(());
        };

        for (plugin_id, epoch) in candidates {
            if shutdown.is_cancelled() {
                break;
            }
            let Some(locked) = self
                .registry
                .lock_approved_package(&catalog_id, &plugin_id)
                .await?
            else {
                continue;
            };
            let api_version = self.api_version.clone();
            let candidate = tokio::task::spawn_blocking(move || {
                let package = locked.package();
                if package.activation_epoch != epoch
                    || !package
                        .permissions
                        .contains(&Permission::ThumbnailPublishedWorker)
                    || !package.permissions.contains(&Permission::AssetPreviewRead)
                {
                    return None;
                }
                let verified = verify_approved_package(package, executor, &api_version).ok()?;
                let manifest = verified.manifest().manifest();
                let worker = manifest.worker.as_ref()?;
                if !worker.abi.is_wit_preview()
                    || verified.worker_module().is_none()
                    || !manifest
                        .optional_permissions
                        .contains(&Permission::ThumbnailPublishedWorker)
                {
                    return None;
                }
                let identity = (
                    package.digest,
                    package.publisher.fingerprint,
                    worker.id.clone(),
                );
                Some((locked, identity))
            })
            .await
            .map_err(|_| AppError::Internal("Plugin trigger verification task failed".into()))?;
            let Some((_approval_guard, (package_digest, publisher_fingerprint, worker_id))) =
                candidate
            else {
                continue;
            };
            if shutdown.is_cancelled() {
                break;
            }
            jobs.enqueue(
                &PluginPreviewJob {
                    approval: PluginPreviewApproval {
                        catalog_id: catalog_id.clone(),
                        plugin_id,
                        publisher_fingerprint,
                        package_digest,
                        activation_epoch: _approval_guard.package().activation_epoch.clone(),
                        background: true,
                    },
                    worker_id,
                    asset_id: asset_id.to_owned(),
                    source_revision: artifact.source.revision,
                },
                Some(published_at_ms),
            )
            .await?;
        }
        Ok(())
    }
}
