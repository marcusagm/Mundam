//! Composes the plugin consumer with desktop resources and the active catalog.

use crate::core::events::AppEventBus;
use crate::{
    bootstrap::AppDirectories,
    core::{
        plugins::{
            derived_data::PluginDerivedDataLedger,
            jobs::{PluginJobStore, PluginWorkerRuntime},
        },
        processing::budget::ProcessingBudget,
    },
    delivery::tauri::plugin_admin::DesktopPluginAdmin,
    feature::plugins::bundled_worker::BundledPluginWorker,
    infra::filesystem::plugin_previews::NativePluginPreviews,
    lifecycle::LifecycleRegistry,
    processing::workers::plugins,
};
use std::sync::Arc;
use tauri::{AppHandle, Manager};

pub(super) fn start(
    app: &AppHandle,
    lifecycle: &Arc<LifecycleRegistry>,
    budget: Arc<ProcessingBudget>,
) {
    let Some(bundle) = app.try_state::<BundledPluginWorker>() else {
        return;
    };
    if app.state::<DesktopPluginAdmin>().safe_mode() {
        return;
    }
    #[cfg(windows)]
    let runtime = {
        if !bundle.is_provisioned() {
            return;
        }
        PluginWorkerRuntime::Available
    };
    #[cfg(macos_worker_pilot)]
    let runtime = bundle.runtime;
    let bundle = bundle.inner().clone();
    let directories = app.state::<AppDirectories>();
    let profile = Arc::new(directories.app_data.clone());
    let previews = Arc::new(NativePluginPreviews::new(
        directories.thumbnails_dir.clone(),
    ));
    let ledger = app
        .state::<Arc<dyn PluginDerivedDataLedger>>()
        .inner()
        .clone();
    let shutdown = lifecycle.child_token();
    let jobs = app.state::<Arc<dyn PluginJobStore>>().inner().clone();
    if matches!(runtime, PluginWorkerRuntime::Available) {
        start_thumbnail_trigger(
            app,
            lifecycle,
            profile.clone(),
            ledger.clone(),
            jobs.clone(),
        );
    }
    let worker_shutdown = shutdown.clone();
    let app_handle = app.clone();
    #[cfg(windows)]
    let lifecycle_owner = lifecycle.clone();
    let handle = tauri::async_runtime::spawn(async move {
        plugins::run(
            jobs.clone(),
            budget,
            worker_shutdown,
            move |lease, cancellation| {
                let app_handle = app_handle.clone();
                let profile = profile.clone();
                let ledger = ledger.clone();
                let previews = previews.clone();
                let bundle = bundle.clone();
                #[cfg(windows)]
                let lifecycle_owner = lifecycle_owner.clone();
                let jobs = jobs.clone();
                let attempt = plugins::attempt(&lease, cancellation.clone());
                async move {
                    let admin = app_handle.state::<DesktopPluginAdmin>();
                    let service = admin.service(&profile).await?;
                    let outcome = async {
                        if !runtime.allows_package(&lease.work.approval.package_digest)
                            || (!matches!(runtime, PluginWorkerRuntime::Available)
                                && lease.work.approval.background)
                        {
                            return Err(crate::core::AppError::Forbidden(
                                "Plugin worker is outside the reference pilot".into(),
                            ));
                        }
                        let worker = service
                            .prepare_signed_worker(ledger, previews.as_ref(), attempt)
                            .await?;
                        #[cfg(windows)]
                        let result = plugins::execute_wit_preview(&bundle, worker, || {
                            lifecycle_owner.report_failure("plugin worker isolation cleanup");
                        })
                        .await;
                        #[cfg(macos_worker_pilot)]
                        let result = worker.execute_macos(&bundle.helper).await;
                        result
                    }
                    .await;
                    plugins::finish(service, jobs.as_ref(), &lease, outcome, &cancellation).await?;
                    Ok(())
                }
            },
        )
        .await;
    });
    lifecycle.register("plugin_worker_queue".into(), shutdown, handle);
    app.manage(runtime);
}

fn start_thumbnail_trigger(
    app: &AppHandle,
    lifecycle: &LifecycleRegistry,
    profile: Arc<std::path::PathBuf>,
    ledger: Arc<dyn PluginDerivedDataLedger>,
    jobs: Arc<dyn PluginJobStore>,
) {
    let events = app.state::<Arc<dyn AppEventBus>>().subscribe();
    let shutdown = lifecycle.child_token();
    let listener_shutdown = shutdown.clone();
    let app = app.clone();
    let handle = tauri::async_runtime::spawn(async move {
        plugins::reconcile_thumbnails(
            events,
            listener_shutdown.clone(),
            jobs.clone(),
            move |asset_id, path, published_at_ms| {
                let app = app.clone();
                let profile = profile.clone();
                let ledger = ledger.clone();
                let jobs = jobs.clone();
                let shutdown = listener_shutdown.clone();
                async move {
                    let admin = app.state::<DesktopPluginAdmin>();
                    let service = admin.service(&profile).await?;
                    service
                        .enqueue_thumbnail_publication(
                            jobs.as_ref(),
                            ledger.as_ref(),
                            &asset_id,
                            &path,
                            published_at_ms,
                            &shutdown,
                        )
                        .await
                }
            },
        )
        .await;
    });
    lifecycle.register("plugin_thumbnail_trigger".into(), shutdown, handle);
}
