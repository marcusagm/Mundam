//! Covers the review ticket and the desktop command state used by Settings.

use super::*;
use crate::{
    bootstrap::AppDirectories,
    delivery::tauri::{admission::IpcAdmission, commands::plugins::*, TEST_LOCAL_APP_URL},
    infra::database::manager::DbManager,
};
use mundam_plugin_sdk::package::{sign_package, signing_key_fingerprint};
use serde_json::{json, Value};
use tauri::{test::MockRuntime, Manager, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_fs::FsExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn signed_fixture(
    version: &str,
    api_range: &str,
) -> Result<(PublisherAnchor, Vec<u8>), Box<dyn std::error::Error>> {
    let mut key = vec![
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    key.extend_from_slice(&[37; 32]);
    let manifest =
        include_bytes!("../../../../../sdk/plugins/v1/examples/reference-review/manifest.json");
    let icon =
        include_bytes!("../../../../../sdk/plugins/v1/examples/reference-review/assets/review.png");
    let mut declaration: Value = serde_json::from_slice(manifest)?;
    declaration["version"] = json!(version);
    declaration["engines"]["mundamApi"] = json!(api_range);
    let bytes = sign_package(&serde_json::to_vec(&declaration)?, icon, &key)?;
    Ok((
        PublisherAnchor {
            namespace: "org.example".into(),
            fingerprint: signing_key_fingerprint(&key)?,
        },
        bytes,
    ))
}

#[tokio::test]
async fn review_consumes_only_the_snapshot_selected_and_expires() -> TestResult {
    let profile = tempfile::tempdir()?;
    let admin = DesktopPluginAdmin::default();
    let service = admin.service(profile.path()).await?;
    let (publisher, bytes) = signed_fixture("1.0.0", ">=1.0.0 <2.0.0")?;
    service.trust_publisher(publisher).await?;

    let (_, ticket) = admin.review(service, bytes.clone()).await?;
    let ticket = ticket.ok_or("review ticket")?;
    admin.discard(Uuid::new_v4()).await;
    assert!(admin.install(service, Uuid::new_v4()).await.is_err());
    admin
        .pending
        .lock()
        .await
        .as_mut()
        .ok_or("pending review")?
        .expires_at = Instant::now();
    assert!(admin.install(service, ticket).await.is_err());
    let (_, ticket) = admin.review(service, bytes.clone()).await?;
    let ticket = ticket.ok_or("review ticket")?;
    admin.discard(ticket).await;
    assert!(admin.install(service, ticket).await.is_err());
    let selected = profile.path().join("review.mundam-plugin");
    tokio::fs::write(&selected, &bytes).await?;
    let (_, ticket) = admin
        .review(service, read_selected_package(&selected).await?)
        .await?;
    let ticket = ticket.ok_or("review ticket")?;
    tokio::fs::write(&selected, b"replaced after review").await?;
    assert!(!admin.install(service, ticket).await?.enabled);
    assert!(admin.install(service, ticket).await.is_err());
    let (_, incompatible) = signed_fixture("1.0.0", ">=2.0.0 <3.0.0")?;
    let (review, ticket, needs_trust) = admin.review_selected(service, incompatible).await?;
    assert!(!review.preview.compatible);
    assert!(review.replacement.is_none());
    assert!(ticket.is_none());
    assert!(!needs_trust);
    let plugin_id = "org.example.reference-review";
    let (activation, ..) = admin
        .review_activation(service, "catalog-a".into(), plugin_id)
        .await?;
    assert!(admin
        .enable(service, "catalog-b", activation, vec![])
        .await
        .is_err());
    assert!(admin
        .enable(service, "catalog-a", activation, vec![])
        .await
        .is_err());
    let (activation, ..) = admin
        .review_activation(service, "catalog-a".into(), plugin_id)
        .await?;
    admin
        .enable(service, "catalog-a", activation, vec![])
        .await?;
    assert!(admin
        .enable(service, "catalog-a", activation, vec![])
        .await
        .is_err());
    let oversized = profile.path().join("oversized.mundam-plugin");
    tokio::fs::write(&oversized, vec![0; MAX_PACKAGE_BYTES + 1]).await?;
    assert!(read_selected_package(&oversized).await.is_err());
    Ok(())
}

fn invoke(window: &WebviewWindow<MockRuntime>, command: &str, body: Value) -> Result<Value, Value> {
    tauri::test::get_ipc_response(
        window,
        tauri::webview::InvokeRequest {
            cmd: command.into(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: TEST_LOCAL_APP_URL
                .parse()
                .map_err(|_| json!("invalid URL"))?,
            body: tauri::ipc::InvokeBody::Json(body),
            headers: Default::default(),
            invoke_key: tauri::test::INVOKE_KEY.into(),
        },
    )?
    .deserialize()
    .map_err(|error| json!(error.to_string()))
}

#[test]
fn plugin_annotation_export_ipc_requires_an_authorized_path_and_main_window() -> TestResult {
    let directory = tempfile::tempdir()?;
    let database =
        tauri::async_runtime::block_on(DbManager::new(&directory.path().join("catalog.sqlite")))?;
    let admission = Arc::new(IpcAdmission::default());
    let app = tauri::test::mock_builder()
        .manage(admission.clone())
        .manage(Arc::new(database))
        .plugin(tauri_plugin_fs::init())
        .invoke_handler(tauri::generate_handler![export_plugin_annotations])
        .build(crate::application_context::<MockRuntime>())?;
    let main = WebviewWindowBuilder::new(&app, "main", Default::default()).build()?;
    let auxiliary = WebviewWindowBuilder::new(&app, "startup", Default::default()).build()?;
    let path = directory.path().join("annotations.json");
    let command = "export_plugin_annotations";
    assert!(invoke(&main, command, json!({"path": path})).is_err());
    app.fs_scope().allow_file(&path)?;
    assert!(invoke(&auxiliary, command, json!({"path": path})).is_err());
    assert!(!path.exists());
    assert_eq!(
        invoke(&main, command, json!({"path": path})).map_err(|error| error.to_string())?,
        0
    );
    let document: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    assert!(document["catalogId"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
    assert_eq!(document["fields"], json!([]));
    admission.close();
    let error = invoke(&main, command, json!({"path": path}))
        .err()
        .ok_or("export admitted after shutdown")?;
    assert_eq!(error["code"], "CANCELLED");
    Ok(())
}

#[test]
fn settings_ipc_uses_the_managed_profile_for_trust_and_revocation() -> TestResult {
    use crate::{
        core::plugins::jobs::PluginJobStore, infra::database::plugin_jobs::SqlitePluginJobStore,
    };
    let profile = tempfile::tempdir()?;
    let path = profile.path();
    let database = tauri::async_runtime::block_on(DbManager::new(&path.join("catalog.sqlite")))?;
    tauri::async_runtime::block_on(async {
        sqlx::query(
            "INSERT INTO assets (id, name, path, state, format_type, family, file_size)
                     VALUES ('asset', 'image.png', 'image.png', 'IDLE', 'png', 'IMAGE', 1)",
        )
        .execute(database.pool())
        .await
    })?;
    let plugin_ledger: Arc<dyn crate::core::plugins::asset_data::PluginAssetDataLedger> =
        Arc::new(crate::infra::database::ledger::SqliteAssetLedger::new(
            database.pool().clone(),
            Arc::new(crate::infra::events::TokioEventBus::new()),
            path.into(),
            Arc::new(crate::core::path_guard::LedgerPathGuard::new()),
        ));
    let jobs: Arc<dyn PluginJobStore> = Arc::new(SqlitePluginJobStore(database.pool().clone()));
    let app = tauri::test::mock_builder()
        .manage(Arc::new(IpcAdmission::default()))
        .manage(DesktopPluginAdmin::default())
        .manage(Arc::new(database))
        .manage(jobs)
        .manage(plugin_ledger)
        .manage(AppDirectories {
            app_data: path.into(),
            db_path: path.join("catalog.sqlite"),
            settings_path: path.join("settings.json"),
            thumbnails_dir: path.join("thumbnails"),
            previews_dir: path.join("previews"),
        })
        .invoke_handler(tauri::generate_handler![
            list_plugin_settings,
            get_plugin_worker_activity,
            list_stored_plugin_data,
            review_stored_plugin_data,
            purge_stored_plugin_data,
            get_plugin_presentation,
            get_plugin_inspector_values,
            inspect_plugin_histogram,
            save_plugin_inspector_value,
            trust_plugin_publisher,
            trust_reviewed_plugin_publisher,
            revoke_plugin_publisher,
            install_reviewed_plugin,
            review_plugin_activation,
            enable_reviewed_plugin,
            disable_installed_plugin,
            review_plugin_rollback,
            remove_installed_plugin
        ])
        .build(crate::application_context::<MockRuntime>())?;
    let window = WebviewWindowBuilder::new(&app, "main", Default::default()).build()?;
    let auxiliary = WebviewWindowBuilder::new(&app, "design-system", Default::default()).build()?;
    assert!(invoke(&auxiliary, "list_plugin_settings", json!({})).is_err());
    assert!(invoke(&auxiliary, "get_plugin_worker_activity", json!({})).is_err());
    assert!(invoke(&auxiliary, "list_stored_plugin_data", json!({})).is_err());
    assert!(invoke(&auxiliary, "get_plugin_presentation", json!({})).is_err());
    assert!(!path.join("plugins.sqlite").exists());
    let call =
        |command, payload| invoke(&window, command, payload).map_err(|error| error.to_string());
    assert_eq!(
        call("list_plugin_settings", json!({}))?,
        json!({"publishers": [], "installed": [], "safeMode": false})
    );
    assert_eq!(
        call("get_plugin_worker_activity", json!({}))?,
        json!({"runtime": "unavailable", "workers": []})
    );
    assert!(path.join("plugins.sqlite").is_file());
    let identity = json!({"namespace": "org.other", "fingerprint": "AB".repeat(32)});
    call("trust_plugin_publisher", identity.clone())?;
    let publishers = call("list_plugin_settings", json!({}))?;
    assert_eq!(publishers["publishers"][0]["fingerprint"], "ab".repeat(32));
    assert_eq!(publishers["publishers"][0]["revoked"], false);
    call("revoke_plugin_publisher", identity)?;
    assert_eq!(
        call("list_plugin_settings", json!({}))?["publishers"][0]["revoked"],
        true
    );
    assert!(call(
        "install_reviewed_plugin",
        json!({"reviewId": Uuid::new_v4()})
    )
    .is_err());
    let admin = app.state::<DesktopPluginAdmin>();
    let (publisher, bytes) = signed_fixture("1.0.0", ">=1.0.0 <2.0.0")?;
    let ticket = tauri::async_runtime::block_on(async {
        let service = admin.service(path).await?;
        let mut invalid = bytes.clone();
        if let Some(last) = invalid.last_mut() {
            *last ^= 1;
        }
        assert!(admin.review_selected(service, invalid).await.is_err());
        let (_, cancelled, _) = admin.review_selected(service, bytes.clone()).await?;
        let cancelled = cancelled.ok_or_else(expired_review)?;
        admin.discard(cancelled).await;
        assert!(admin.trust_reviewed(service, cancelled).await.is_err());
        let (change, ticket, needs_trust) = admin.review_selected(service, bytes).await?;
        assert!(needs_trust);
        assert!(change.preview.publisher == publisher);
        ticket.ok_or_else(expired_review)
    })?;
    assert!(call("install_reviewed_plugin", json!({"reviewId": ticket})).is_err());
    assert!(invoke(
        &auxiliary,
        "trust_reviewed_plugin_publisher",
        json!({"reviewId": ticket})
    )
    .is_err());
    let trusted = call(
        "trust_reviewed_plugin_publisher",
        json!({"reviewId": ticket}),
    )?;
    assert_eq!(trusted["publisherTrusted"], true);
    assert_eq!(
        trusted["publisherFingerprint"],
        fingerprint_hex(&publisher.fingerprint)
    );
    assert!(call(
        "trust_reviewed_plugin_publisher",
        json!({"reviewId": ticket})
    )
    .is_err());
    assert_eq!(
        call("list_plugin_settings", json!({}))?["installed"],
        json!([])
    );
    call(
        "install_reviewed_plugin",
        json!({"reviewId": trusted["reviewId"]}),
    )?;
    let reference = json!({"pluginId": "org.example.reference-review"});
    let activation = call("review_plugin_activation", reference.clone())?;
    assert_eq!(
        activation["requiredPermissions"],
        json!([
            "selection.read",
            "assetData.own.read",
            "assetData.own.write"
        ])
    );
    call(
        "enable_reviewed_plugin",
        json!({"reviewId": activation["reviewId"], "optionalPermissions": []}),
    )?;
    assert_eq!(
        call("list_plugin_settings", json!({}))?["installed"][0]["enabled"],
        true
    );
    let presentation = call("get_plugin_presentation", json!({}))?;
    assert_eq!(
        presentation["sections"][0]["fields"][0],
        json!({
            "fieldId": "reviewed", "kind": "checkbox", "label": "Reference reviewed", "defaultValue": false
        })
    );
    let target = json!({
        "assetId": "asset", "pluginId": "org.example.reference-review", "sectionId": "review",
        "packageRevision": presentation["sections"][0]["packageRevision"]
    });
    let histogram = json!({"target": target, "calculate": false});
    assert_eq!(
        call("inspect_plugin_histogram", histogram.clone())?,
        json!({"status": "runtimeUnavailable"})
    );
    assert!(invoke(&auxiliary, "inspect_plugin_histogram", histogram).is_err());
    let edit =
        json!({"target": target, "fieldId": "reviewed", "expectedRevision": "0", "value": true});
    assert!(invoke(
        &auxiliary,
        "get_plugin_inspector_values",
        json!({"target": target})
    )
    .is_err());
    assert!(invoke(
        &auxiliary,
        "save_plugin_inspector_value",
        json!({"edit": edit})
    )
    .is_err());
    assert_eq!(
        call("get_plugin_inspector_values", json!({"target": target}))?,
        json!([{"fieldId":"reviewed", "state":{"status":"available","value":false,"revision":"0","writable":true}}])
    );
    assert_eq!(
        call("save_plugin_inspector_value", json!({"edit": edit}))?,
        json!({"status":"saved","value":true,"revision":"1"})
    );
    assert_eq!(
        call("save_plugin_inspector_value", json!({"edit": edit}))?,
        json!({"status":"conflict"})
    );
    let mut stale_target = target.clone();
    stale_target["packageRevision"] = json!("ab".repeat(32));
    assert!(call(
        "get_plugin_inspector_values",
        json!({"target": stale_target})
    )
    .is_err());
    call("disable_installed_plugin", reference.clone())?;
    assert!(call("save_plugin_inspector_value", json!({"edit": edit})).is_err());
    assert_eq!(
        call("get_plugin_presentation", json!({}))?,
        json!({"sections": [], "screens": [], "commands": []})
    );
    assert_eq!(
        call("list_plugin_settings", json!({}))?["installed"][0]["approved"],
        false
    );
    let (_, update) = signed_fixture("1.1.0", ">=1.0.0 <2.0.0")?;
    let reviewed = tauri::async_runtime::block_on(async {
        let service = admin.service(path).await?;
        let (_, ticket) = admin.review(service, update).await?;
        ticket.ok_or_else(expired_review)
    })?;
    let installed = call("install_reviewed_plugin", json!({"reviewId": reviewed}))?;
    assert_eq!(installed["rollbackVersion"], "1.0.0");
    let rollback = call("review_plugin_rollback", reference)?;
    assert_eq!(rollback["replacement"]["kind"], "rollback");
    assert_eq!(rollback["replacement"]["currentVersion"], "1.1.0");
    let restored = call(
        "install_reviewed_plugin",
        json!({"reviewId": rollback["reviewId"]}),
    )?;
    assert_eq!(restored["version"], "1.0.0");
    call(
        "remove_installed_plugin",
        json!({
            "pluginId": restored["id"],
            "packageRevision": restored["packageRevision"]
        }),
    )?;
    let inventory = call("list_stored_plugin_data", json!({}))?;
    let owner = &inventory[0]["owner"];
    assert_eq!(owner["pluginId"], restored["id"]);
    assert_eq!(inventory[0]["counts"]["annotations"], 1);
    let review = call("review_stored_plugin_data", json!({"owner": owner}))?;
    let request = json!({"owner": owner, "revision": review["revision"]});
    assert!(invoke(&auxiliary, "purge_stored_plugin_data", request.clone()).is_err());
    assert_eq!(call("purge_stored_plugin_data", request.clone())?, true);
    assert_eq!(call("purge_stored_plugin_data", request)?, false);
    assert_eq!(call("list_stored_plugin_data", json!({}))?, json!([]));
    assert_eq!(
        call("list_plugin_settings", json!({}))?["installed"],
        json!([])
    );
    Ok(())
}
