#![deny(clippy::unwrap_used)]
#![deny(clippy::expect_used)]

// Unit tests are library targets, so Cargo's link-arg-tests does not cover them.
#[cfg(all(test, target_os = "windows"))]
#[link(name = "resource", kind = "static")]
extern "C" {}

pub mod bootstrap;
pub mod core;
pub mod delivery;
pub mod feature;
pub mod infra;
pub mod lifecycle;
pub mod processing;
use tauri::Manager;

/// Single expansion of the Tauri context; a second `generate_context!` in the same
/// test binary redefines `_EMBED_INFO_PLIST` on macOS.
pub(crate) fn application_context<R: tauri::Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

/// Runs the application.
#[allow(clippy::expect_used)]
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Initialize structured tracing
    crate::infra::telemetry::init_telemetry();

    let context = application_context::<tauri::Wry>();
    #[cfg(target_os = "linux")]
    crate::bootstrap::linux_video::apply(&context.config().identifier);
    #[cfg(target_os = "linux")]
    crate::bootstrap::linux_graphics::apply(&context.config().identifier);

    let builder = crate::bootstrap::startup::register_state(tauri::Builder::default())
        .manage(crate::delivery::external_api::desktop::DesktopImportService::default())
        .manage(crate::delivery::tauri::plugin_admin::DesktopPluginAdmin::from_environment())
        .manage(std::sync::Arc::new(
            crate::delivery::tauri::admission::IpcAdmission::default(),
        ))
        .plugin(tauri_plugin_clipboard_manager::init());
    builder
        .register_asynchronous_uri_scheme_protocol(
            "thumb",
            move |protocol_context, request, responder| {
                let application_handle = protocol_context.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    let response = crate::delivery::protocols::asset::handler_async(
                        &application_handle,
                        &request,
                    )
                    .await;
                    responder.respond(response);
                });
            },
        )
        .register_asynchronous_uri_scheme_protocol(
            "asset",
            move |protocol_context, request, responder| {
                let application_handle = protocol_context.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    let response = crate::delivery::protocols::asset::handler_async(
                        &application_handle,
                        &request,
                    )
                    .await;
                    responder.respond(response);
                });
            },
        )
        .register_uri_scheme_protocol("video", move |protocol_context, request| {
            crate::delivery::protocols::video::handler(protocol_context.app_handle(), &request)
        })
        .register_uri_scheme_protocol("audio", move |protocol_context, request| {
            crate::delivery::protocols::audio::handler(protocol_context.app_handle(), &request)
        })
        .setup(|app| {
            let app_handle = app.handle();

            let resource_dir = app_handle.path().resource_dir()?;
            #[cfg(windows)]
            app_handle.manage(
                crate::feature::plugins::bundled_worker::BundledPluginWorker::new(
                    resource_dir.clone(),
                ),
            );
            #[cfg(macos_worker_pilot)]
            if let Some(worker) = crate::feature::plugins::bundled_worker::BundledPluginWorker::new(
                &resource_dir,
                &app_handle.config().identifier,
            ) {
                app_handle.manage(worker);
            }
            std::env::set_var("MUNDAM_RESOURCE_DIR", resource_dir);

            crate::bootstrap::system::init_lifecycle(app_handle);
            app_handle
                .state::<std::sync::Arc<crate::delivery::tauri::admission::IpcAdmission>>()
                .register_lifecycle_owner(
                    app_handle
                        .state::<std::sync::Arc<crate::lifecycle::LifecycleRegistry>>()
                        .inner(),
                );
            app_handle.manage(std::sync::Arc::new(
                crate::delivery::protocols::admission::ProtocolAdmission::default(),
            ));
            app_handle.manage(crate::feature::shutdown::ShutdownService::default());
            #[cfg(target_os = "macos")]
            crate::bootstrap::macos_shutdown::install(app_handle)?;
            crate::bootstrap::startup::start(app_handle);

            Ok(())
        })
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_http::init())
        .invoke_handler(tauri::generate_handler![
            delivery::tauri::startup::get_startup_state,
            delivery::tauri::startup::report_startup_stage,
            delivery::tauri::startup::complete_startup,
            delivery::tauri::startup::fail_frontend_startup,
            delivery::tauri::shutdown::get_shutdown_state,
            delivery::tauri::shutdown::acknowledge_shutdown_presentation,
            // IPC Commands
            delivery::tauri::commands::text_files::read_text_file,
            delivery::tauri::commands::text_files::write_text_file,
            delivery::tauri::commands::queries::get_assets,
            delivery::tauri::commands::queries::get_asset,
            delivery::tauri::commands::queries::get_assets_by_ids,
            delivery::tauri::commands::queries::list_folders,
            delivery::tauri::commands::queries::list_tags,
            delivery::tauri::commands::queries::search_assets,
            delivery::tauri::commands::queries::get_tags_for_asset,
            delivery::tauri::commands::queries::get_tags_for_assets,
            delivery::tauri::commands::queries::get_all_subfolders,
            delivery::tauri::commands::queries::get_subfolder_counts,
            delivery::tauri::commands::queries::get_location_root_counts,
            delivery::tauri::commands::queries::get_smart_folders,
            delivery::tauri::commands::queries::get_library_stats,
            delivery::tauri::commands::queries::get_asset_exif,
            delivery::tauri::commands::queries::get_asset_colors,
            delivery::tauri::commands::queries::get_library_cache_stats,
            delivery::tauri::commands::mutations::create_folder,
            delivery::tauri::commands::mutations::remove_location,
            delivery::tauri::commands::mutations::review_location_removal,
            delivery::tauri::commands::mutations::start_indexing,
            delivery::tauri::commands::mutations::set_asset_folder,
            delivery::tauri::commands::mutations::update_asset_tags,
            delivery::tauri::commands::mutations::create_tag,
            delivery::tauri::commands::mutations::import_tags,
            delivery::tauri::commands::mutations::update_tag,
            delivery::tauri::commands::mutations::delete_tag,
            delivery::tauri::commands::mutations::add_tags_to_assets_batch,
            delivery::tauri::commands::mutations::remove_tags_from_assets_batch,
            delivery::tauri::commands::mutations::replace_tags_for_assets_batch,
            delivery::tauri::commands::mutations::save_smart_folder,
            delivery::tauri::commands::mutations::update_smart_folder,
            delivery::tauri::commands::mutations::delete_smart_folder,
            delivery::tauri::commands::mutations::update_asset_rating,
            delivery::tauri::commands::mutations::update_asset_notes,
            delivery::tauri::commands::mutations::update_asset_discovery,
            delivery::tauri::commands::mutations::reextract_asset_colors,
            delivery::tauri::commands::mutations::request_thumbnail_regenerate,
            delivery::tauri::commands::mutations::run_db_maintenance,
            delivery::tauri::commands::mutations::send_telemetry_log,
            delivery::tauri::commands::mutations::verify_thumbnails,
            delivery::tauri::commands::mutations::cleanup_cache,
            delivery::tauri::commands::mutations::clear_cache,
            // Duplicates
            delivery::tauri::commands::duplicates::get_duplicate_groups,
            delivery::tauri::commands::duplicates::get_duplicate_candidates,
            delivery::tauri::commands::duplicates::resolve_duplicate_group,
            delivery::tauri::commands::duplicates::undo_duplicate_resolution,
            delivery::tauri::commands::duplicates::start_duplicate_scan,
            delivery::tauri::commands::duplicates::cancel_duplicate_scan,
            delivery::tauri::commands::duplicates::get_duplicate_scan_status,
            delivery::tauri::commands::duplicates::apply_duplicate_metadata_merge,
            delivery::tauri::commands::duplicates::update_duplicate_rule_set,
            delivery::tauri::commands::duplicates::get_active_duplicate_rule_set,
            delivery::tauri::commands::duplicates::rebuild_duplicate_index,
            delivery::tauri::commands::mutations::copy_files_to_clipboard,
            delivery::tauri::commands::library::library_operation,
            delivery::tauri::commands::library::folder_recovery_directory,
            delivery::tauri::commands::library::folder_recovery_history,
            delivery::tauri::commands::library::get_import_preference,
            delivery::tauri::commands::library::set_import_preference,
            delivery::tauri::commands::plugins::list_plugin_settings,
            delivery::tauri::commands::plugins::get_plugin_worker_activity,
            delivery::tauri::commands::plugins::export_plugin_annotations,
            delivery::tauri::commands::plugins::list_stored_plugin_data,
            delivery::tauri::commands::plugins::review_stored_plugin_data,
            delivery::tauri::commands::plugins::purge_stored_plugin_data,
            delivery::tauri::commands::plugins::get_plugin_presentation,
            delivery::tauri::commands::plugins::get_plugin_inspector_values,
            delivery::tauri::commands::plugins::inspect_plugin_histogram,
            delivery::tauri::commands::plugins::save_plugin_inspector_value,
            delivery::tauri::commands::plugins::trust_plugin_publisher,
            delivery::tauri::commands::plugins::revoke_plugin_publisher,
            delivery::tauri::commands::plugins::choose_plugin_package,
            delivery::tauri::commands::plugins::trust_reviewed_plugin_publisher,
            delivery::tauri::commands::plugins::install_reviewed_plugin,
            delivery::tauri::commands::plugins::discard_plugin_review,
            delivery::tauri::commands::plugins::review_plugin_activation,
            delivery::tauri::commands::plugins::enable_reviewed_plugin,
            delivery::tauri::commands::plugins::disable_installed_plugin,
            delivery::tauri::commands::plugins::review_plugin_rollback,
            delivery::tauri::commands::plugins::remove_installed_plugin,
            delivery::tauri::commands::external_import::get_external_import_status,
            delivery::tauri::commands::external_import::start_external_import,
            delivery::tauri::commands::external_import::stop_external_import,
            delivery::tauri::commands::external_import_pairing::create_external_import_invitation,
            delivery::tauri::commands::external_import_pairing::list_external_import_pairings,
            delivery::tauri::commands::external_import_pairing::approve_external_import_pairing,
            delivery::tauri::commands::external_import_pairing::reject_external_import_pairing,
            delivery::tauri::commands::external_import_pairing::revoke_external_import_client,
            delivery::tauri::commands::mutations::toggle_favorite,
            delivery::tauri::commands::mutations::move_to_trash,
            delivery::tauri::commands::mutations::restore_from_trash,
            delivery::tauri::commands::mutations::empty_trash,
            delivery::tauri::commands::queries::get_library_supported_formats,
            delivery::tauri::commands::queries::get_audio_waveform_data,
            delivery::tauri::thumbnails::set_thumbnail_priority,
            delivery::tauri::thumbnails::get_thumbnail_processing_status,
            delivery::tauri::processing::get_processing_snapshot,
            delivery::tauri::processing::set_processing_worker_paused,
            delivery::tauri::processing::retry_processing_worker,
            delivery::tauri::processing::check_processing_tools,
            // Settings Commands
            delivery::tauri::commands::settings::get_app_settings,
            delivery::tauri::commands::settings::update_app_settings,
            delivery::tauri::commands::settings::get_setting,
            delivery::tauri::commands::settings::set_setting,
            delivery::tauri::commands::queries::get_streaming_token,
            delivery::tauri::commands::streaming::get_streaming_address,
            delivery::tauri::commands::streaming::needs_transcoding,
            delivery::tauri::commands::streaming::is_native_format,
            delivery::tauri::commands::streaming::get_stream_url,
            delivery::tauri::commands::streaming::get_quality_options,
            delivery::tauri::commands::streaming::ffmpeg_available,
            delivery::tauri::commands::streaming::is_cached,
            delivery::tauri::commands::streaming::get_streaming_cache_stats,
            delivery::tauri::commands::streaming::transcode_file,
            delivery::tauri::commands::streaming::cleanup_cache_streaming,
            delivery::tauri::commands::streaming::clear_cache_streaming
        ])
        .build(context)
        .expect("error while building tauri application")
        .run(|app_handle, event| match event {
            tauri::RunEvent::WindowEvent {
                event: tauri::WindowEvent::CloseRequested { api, .. },
                label,
                ..
            } => {
                if label == "shutdown" {
                    api.prevent_close();
                } else if crate::bootstrap::startup::should_shutdown_on_close(app_handle, &label) {
                    api.prevent_close();
                    crate::bootstrap::shutdown::request(app_handle);
                }
            }
            tauri::RunEvent::ExitRequested { api, code, .. } => {
                let authorized = app_handle
                    .state::<crate::feature::shutdown::ShutdownService>()
                    .exit_authorized()
                    .unwrap_or_else(|error| {
                        tracing::error!(%error, "Unable to check shutdown authorization");
                        false
                    });
                if !authorized && code != Some(tauri::RESTART_EXIT_CODE) {
                    api.prevent_exit();
                    crate::bootstrap::shutdown::request(app_handle);
                }
            }
            _ => {}
        });
}
