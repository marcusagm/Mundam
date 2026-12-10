use super::*;
use crate::{
    core::plugins::{InstallApproval, PluginActivationReview, PluginRegistry, PublisherAnchor},
    infra::database::plugins::SqlitePluginRegistry,
};
use mundam_plugin_sdk::package::{sign_package, sign_worker_package, signing_key_fingerprint};
use serde_json::{json, Value};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod macos;

const EXAMPLE_MANIFEST: &[u8] =
    include_bytes!("../../../../../../sdk/plugins/v1/examples/reference-review/manifest.json");
const EXAMPLE_ICON: &[u8] =
    include_bytes!("../../../../../../sdk/plugins/v1/examples/reference-review/assets/review.png");
const WORKER_SOURCE: &str =
    include_str!("../../../../../../sdk/plugins/runtime-probe/tests/fixtures/preview-read.wat");
const WORKER_ID: &str = "read-preview";

struct ApprovalFixture {
    registry: Arc<SqlitePluginRegistry>,
    service: PluginService,
    publisher: PublisherAnchor,
    review: PluginActivationReview,
    preview: Publisher,
}

impl ApprovalFixture {
    async fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let module = wat::parse_str(WORKER_SOURCE)?;
        Self::install(Some(("preview-probe-v1", &module))).await
    }

    async fn install(worker: Option<(&str, &[u8])>) -> Result<Self, Box<dyn std::error::Error>> {
        Self::install_with_result(worker, false).await
    }

    async fn install_with_result(
        worker: Option<(&str, &[u8])>,
        histogram: bool,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let preview = Publisher::new().await?;
        let registry = Arc::new(SqlitePluginRegistry::open(&registry_path(&preview)).await?);
        let service = PluginService::new(registry.clone());
        let mut key = vec![
            0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22,
            0x04, 0x20,
        ];
        key.extend_from_slice(&[29; 32]);
        let mut manifest: Value = serde_json::from_slice(EXAMPLE_MANIFEST)?;
        manifest["optionalPermissions"] = json!(["assetPreview.read"]);
        if worker.is_some_and(|(abi, _)| {
            matches!(abi, "wit-preview-check-v1" | "wit-image-histogram-v1")
        }) {
            manifest["optionalPermissions"] =
                json!(["assetPreview.read", "worker.thumbnailPublished"]);
        }
        if histogram {
            manifest = serde_json::from_slice(include_bytes!(
                "../../../../../../sdk/plugins/v1/examples/wit-preview-check/manifest.json"
            ))?;
            manifest["targets"] = json!([{"platform": "all", "architecture": "all"}]);
        }
        let publisher = PublisherAnchor {
            namespace: "org.example".into(),
            fingerprint: signing_key_fingerprint(&key)?,
        };
        service.trust_publisher(publisher.clone()).await?;
        let bytes = if let Some((abi, module)) = worker {
            manifest["worker"] = json!({"id": WORKER_ID, "abi": abi});
            sign_worker_package(&serde_json::to_vec(&manifest)?, EXAMPLE_ICON, module, &key)?
        } else {
            sign_package(&serde_json::to_vec(&manifest)?, EXAMPLE_ICON, &key)?
        };
        let package = service.preview(bytes.clone()).await?;
        assert_eq!(
            package.experimental_worker_id.as_deref(),
            worker.is_some().then_some(WORKER_ID)
        );
        service
            .install(
                bytes,
                InstallApproval {
                    package_digest: package.package_digest,
                },
            )
            .await?;
        let review = service
            .review_activation(
                preview.fixture.ledger.plugin_catalog_id().await?,
                &package.plugin_id,
            )
            .await?;
        Ok(Self {
            registry,
            service,
            publisher,
            review,
            preview,
        })
    }

    async fn attempt(&self) -> AppResult<PluginPreviewAttempt> {
        let activation_epoch = self
            .registry
            .lock_approved_package(&self.review.catalog_id, &self.review.plugin_id)
            .await?
            .map(|locked| locked.package().activation_epoch.clone())
            .unwrap_or_default();
        Ok(PluginPreviewAttempt {
            plugin_id: self.review.plugin_id.clone(),
            worker_id: WORKER_ID.into(),
            package_digest: self.review.package_digest,
            activation_epoch,
            background: false,
            selected_asset_id: "asset".into(),
            preview_revision: self.preview.revision,
            deadline: Instant::now() + MAX_LEASE_TIME,
            cancellation: CancellationToken::new(),
        })
    }

    async fn enable_preview(&self) -> AppResult<()> {
        self.service
            .enable(&self.review, vec![Permission::AssetPreviewRead])
            .await
    }

    async fn enable_thumbnail_trigger(&self) -> AppResult<()> {
        self.service
            .enable(
                &self.review,
                vec![
                    Permission::AssetPreviewRead,
                    Permission::ThumbnailPublishedWorker,
                ],
            )
            .await
    }

    async fn prepare(&self, attempt: PluginPreviewAttempt) -> AppResult<ApprovedPluginWorker> {
        self.service
            .prepare_signed_worker(self.preview.fixture.ledger.clone(), &self.preview, attempt)
            .await
    }
}

#[tokio::test]
async fn plugin_inspector_histogram_requires_live_approval_and_reads_only_the_current_source(
) -> TestResult {
    use crate::{
        core::plugins::{
            asset_data::PluginSectionTarget,
            inspector::PluginHistogramState,
            jobs::{PluginWorkerResult, PluginWorkerRuntime},
        },
        infra::database::plugin_jobs::SqlitePluginJobStore,
    };

    let module = wat::parse_str("(component)")?;
    let fixture =
        ApprovalFixture::install_with_result(Some(("wit-image-histogram-v1", &module)), true)
            .await?;
    fixture.service.enable(&fixture.review, Vec::new()).await?;
    let ledger = fixture.preview.fixture.ledger.as_ref();
    let jobs = SqlitePluginJobStore(fixture.preview.fixture.pool.clone());
    let locked = fixture
        .registry
        .lock_approved_package(&fixture.review.catalog_id, &fixture.review.plugin_id)
        .await?
        .ok_or("missing approval")?;
    let revision = locked.package().revision();
    drop(locked);
    let target = || PluginSectionTarget {
        asset_id: "asset".into(),
        plugin_id: fixture.review.plugin_id.clone(),
        section_id: "histogram".into(),
        package_revision: revision.clone(),
    };
    assert!(matches!(
        fixture
            .service
            .inspector_histogram(
                ledger,
                &jobs,
                target(),
                PluginWorkerRuntime::Unavailable,
                true
            )
            .await?,
        PluginHistogramState::RuntimeUnavailable
    ));
    assert!(!jobs.has_due_work().await?);
    assert!(matches!(
        fixture
            .service
            .inspector_histogram(
                ledger,
                &jobs,
                target(),
                PluginWorkerRuntime::ReferencePackage([0; 32]),
                true
            )
            .await?,
        PluginHistogramState::RuntimeUnavailable
    ));
    assert!(!jobs.has_due_work().await?);
    let runtime = PluginWorkerRuntime::Available;
    assert!(matches!(
        fixture
            .service
            .inspector_histogram(ledger, &jobs, target(), runtime, false)
            .await?,
        PluginHistogramState::ReadyToCalculate
    ));
    assert!(!jobs.has_due_work().await?);
    let mut stale = target();
    stale.package_revision = "0".repeat(64);
    assert!(fixture
        .service
        .inspector_histogram(ledger, &jobs, stale, runtime, true)
        .await
        .is_err());
    assert!(matches!(
        fixture
            .service
            .inspector_histogram(ledger, &jobs, target(), runtime, true)
            .await?,
        PluginHistogramState::Pending
    ));
    assert!(matches!(
        fixture
            .service
            .inspector_histogram(ledger, &jobs, target(), runtime, true)
            .await?,
        PluginHistogramState::Pending
    ));
    let lease = jobs.claim().await?.ok_or("missing selected image job")?;
    assert!(!lease.work.approval.background);
    assert!(jobs.claim().await?.is_none());
    let mut counts = [0; 256];
    counts[0] = 6;
    assert!(
        fixture
            .service
            .publish_worker_result(
                &jobs,
                &lease,
                PluginWorkerResult::ImageHistogram {
                    width: 2,
                    height: 3,
                    channels: Box::new([counts; 3]),
                }
            )
            .await?
    );
    let PluginHistogramState::Available { data } = fixture
        .service
        .inspector_histogram(ledger, &jobs, target(), runtime, false)
        .await?
    else {
        return Err("missing cached histogram".into());
    };
    assert_eq!((data.width, data.height, data.red[0]), (2, 3, 6));
    fixture.preview.regenerate().await?;
    assert!(matches!(
        fixture
            .service
            .inspector_histogram(ledger, &jobs, target(), runtime, false)
            .await?,
        PluginHistogramState::NeedsPreview
    ));
    fixture
        .service
        .revoke_publisher(fixture.publisher.clone())
        .await?;
    assert!(fixture
        .service
        .inspector_histogram(ledger, &jobs, target(), runtime, true)
        .await
        .is_err());
    Ok(())
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "stage the bundled worker and generate the histogram component"]
async fn plugin_worker_histogram_publishes_versioned_rgb_bins_from_lpac() -> TestResult {
    use crate::{
        core::plugins::derived_data::PluginDerivedResultKey,
        feature::plugins::bundled_worker::BundledPluginWorker,
        infra::database::plugin_jobs::SqlitePluginJobStore, processing::workers::plugins,
    };
    use std::path::Path;

    let component = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../sdk/plugins/v1/examples/wit-preview-check/target/histogram-fixture/wasm32-unknown-unknown/release/image-histogram.component.wasm",
    ))?;
    let executable = std::env::current_exe()?;
    let root = executable
        .parent()
        .and_then(Path::parent)
        .ok_or("missing Cargo profile directory")?;
    let bundle = BundledPluginWorker::new(root.to_path_buf());
    let fixture = ApprovalFixture::install(Some(("wit-image-histogram-v1", &component))).await?;
    fixture.enable_thumbnail_trigger().await?;
    let ledger = &fixture.preview.fixture.ledger;
    let jobs = SqlitePluginJobStore(fixture.preview.fixture.pool.clone());
    let shutdown = CancellationToken::new();
    fixture
        .service
        .enqueue_thumbnail_publication(
            &jobs,
            ledger.as_ref(),
            "asset",
            &fixture.preview.cache_file,
            i64::MAX,
            &shutdown,
        )
        .await?;
    let lease = jobs.claim().await?.ok_or("missing histogram job")?;
    let worker = fixture
        .prepare(plugins::attempt(&lease, shutdown.clone()))
        .await?;
    let output = plugins::execute_wit_preview(&bundle, worker, || {}).await?;
    assert!(matches!(
        output,
        mundam_runtime_transport::Outcome::HistogramCompleted(_)
    ));
    assert!(plugins::finish(&fixture.service, &jobs, &lease, Ok(output), &shutdown).await?);
    let key = PluginDerivedResultKey {
        asset_id: lease.work.asset_id.clone(),
        plugin_id: lease.work.approval.plugin_id.clone(),
        publisher_fingerprint: lease.work.approval.publisher_fingerprint,
        result_id: "image-histogram".into(),
        package_digest: lease.work.approval.package_digest,
        schema_version: 1,
    };
    let result = ledger
        .read_plugin_derived_result(&key, lease.work.source_revision)
        .await?
        .ok_or("missing histogram result")?;
    assert_eq!(result["width"], json!(2));
    assert_eq!(result["height"], json!(3));
    for name in ["red", "green", "blue"] {
        assert_eq!(result[name].as_array().map(Vec::len), Some(256));
    }
    assert_eq!(result["red"][7], json!(6));
    assert_eq!(result["green"][21], json!(3));
    assert_eq!(result["green"][32], json!(3));
    assert_eq!(result["blue"][201], json!(6));
    let state: String = sqlx::query_scalar("SELECT state FROM plugin_worker_jobs WHERE id = ?")
        .bind(&lease.job_id)
        .fetch_one(&fixture.preview.fixture.pool)
        .await?;
    assert_eq!(state, "succeeded");
    Ok(())
}

#[tokio::test]
async fn plugin_thumbnail_trigger_requires_current_explicit_consent_and_publication() -> TestResult
{
    use crate::infra::database::plugin_jobs::SqlitePluginJobStore;

    let fixture = ApprovalFixture::install(Some((
        "wit-preview-check-v1",
        &wat::parse_str("(component)")?,
    )))
    .await?;
    let pool = &fixture.preview.fixture.pool;
    let jobs = SqlitePluginJobStore(pool.clone());
    let shutdown = CancellationToken::new();
    let enqueue = async |path: &str, published_at_ms| {
        fixture
            .service
            .enqueue_thumbnail_publication(
                &jobs,
                fixture.preview.fixture.ledger.as_ref(),
                "asset",
                path,
                published_at_ms,
                &shutdown,
            )
            .await
    };
    let count = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM plugin_worker_jobs")
            .fetch_one(pool)
            .await
    };
    fixture.enable_preview().await?;
    enqueue(&fixture.preview.cache_file, i64::MAX).await?;
    assert_eq!(count().await?, 0);
    fixture.enable_thumbnail_trigger().await?;
    enqueue(&fixture.preview.cache_file, 1).await?;
    enqueue("obsolete.webp", i64::MAX).await?;
    assert_eq!(count().await?, 0);
    enqueue(&fixture.preview.cache_file, i64::MAX).await?;
    enqueue(&fixture.preview.cache_file, i64::MAX).await?;
    assert_eq!(count().await?, 1);
    let lease = jobs.claim().await?.ok_or("missing triggered job")?;
    assert!(lease.work.approval.background);
    let mut attempt = fixture.attempt().await?;
    attempt.background = lease.work.approval.background;
    let prepared = fixture.prepare(attempt).await?;
    fixture.enable_preview().await?;
    let mut current = fixture.attempt().await?;
    current.background = true;
    assert!(matches!(
        fixture.prepare(current).await,
        Err(AppError::Forbidden(_))
    ));
    assert!(matches!(
        prepared.admit_launch().await,
        Err(AppError::Forbidden(_))
    ));
    assert!(
        fixture
            .service
            .publish_wit_preview(&jobs, &lease, *b"RIFFWEBP")
            .await?
    );
    let state: String = sqlx::query_scalar("SELECT state FROM plugin_worker_jobs")
        .fetch_one(pool)
        .await?;
    assert_eq!(state, "obsolete");
    Ok(())
}

fn registry_path(preview: &Publisher) -> std::path::PathBuf {
    preview.fixture.data.path().join("plugins.sqlite")
}

#[tokio::test]
async fn plugin_worker_activity_uses_live_catalog_grants_and_activation_epoch() -> TestResult {
    use crate::infra::database::plugin_jobs::SqlitePluginJobStore;

    let fixture = ApprovalFixture::install(Some((
        "wit-preview-check-v1",
        &wat::parse_str("(component)")?,
    )))
    .await?;
    fixture.enable_thumbnail_trigger().await?;
    let ledger = &fixture.preview.fixture.ledger;
    let jobs = SqlitePluginJobStore(fixture.preview.fixture.pool.clone());
    fixture
        .service
        .enqueue_thumbnail_publication(
            &jobs,
            ledger.as_ref(),
            "asset",
            &fixture.preview.cache_file,
            i64::MAX,
            &CancellationToken::new(),
        )
        .await?;
    let catalog = &fixture.review.catalog_id;
    let active = fixture.service.worker_activity(&jobs, catalog).await?;
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].queued, 1);
    assert!(fixture
        .service
        .worker_activity(&jobs, "other-catalog")
        .await?
        .is_empty());
    fixture.enable_preview().await?;
    assert!(fixture
        .service
        .worker_activity(&jobs, catalog)
        .await?
        .is_empty());
    fixture.enable_thumbnail_trigger().await?;
    fixture
        .service
        .revoke_publisher(fixture.publisher.clone())
        .await?;
    assert!(fixture
        .service
        .worker_activity(&jobs, catalog)
        .await?
        .is_empty());
    Ok(())
}

#[async_trait]
impl PluginPreviewStorage for Publisher {
    async fn read_thumbnail(&self, file_name: &str) -> AppResult<Vec<u8>> {
        assert_eq!(file_name, self.cache_file);
        Ok(self.encoded.clone())
    }
}

#[tokio::test]
async fn plugin_preview_approval_requires_exact_package_permission_and_catalog() -> TestResult {
    let fixture = ApprovalFixture::new().await?;
    let other_catalog = fixture
        .service
        .review_activation("other-catalog".into(), &fixture.review.plugin_id)
        .await?;
    fixture
        .service
        .enable(&other_catalog, vec![Permission::AssetPreviewRead])
        .await?;
    fixture.service.enable(&fixture.review, vec![]).await?;
    assert!(matches!(
        fixture.prepare(fixture.attempt().await?).await,
        Err(AppError::Forbidden(_))
    ));

    fixture.enable_preview().await?;
    let mut attempt = fixture.attempt().await?;
    attempt.package_digest[0] ^= 1;
    assert!(matches!(
        fixture.prepare(attempt).await,
        Err(AppError::Forbidden(_))
    ));
    let mut attempt = fixture.attempt().await?;
    attempt.worker_id = "other-worker".into();
    assert!(matches!(
        fixture.prepare(attempt).await,
        Err(AppError::Forbidden(_))
    ));

    let safe_mode = PluginService::new(fixture.registry.clone()).with_safe_mode(true);
    assert!(matches!(
        safe_mode
            .prepare_signed_worker(
                fixture.preview.fixture.ledger.clone(),
                &fixture.preview,
                fixture.attempt().await?
            )
            .await,
        Err(AppError::Forbidden(_))
    ));
    let (module, mut preview) = fixture
        .prepare(fixture.attempt().await?)
        .await?
        .admit_launch()
        .await?;
    assert_eq!(module, wat::parse_str(WORKER_SOURCE)?);
    let offer = preview.offer();
    assert_eq!(
        preview.read(offer.handle, 0, offer.byte_count).await?,
        fixture.preview.encoded
    );
    Ok(())
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[tokio::test]
#[ignore = "stage the bundle resource and generate the WIT component before running this test"]
async fn plugin_worker_queue_runs_signed_preview_in_the_bundled_helper() -> TestResult {
    use crate::{
        core::{
            ledger::{command::LedgerCommand, port::TransactionalAssetLedger},
            processing::{
                budget::ProcessingBudget, control::WorkerKind, ProcessingKind,
                ProcessingRepository, ProcessingResult, PublishedThumbnail,
            },
        },
        feature::plugins::bundled_worker::BundledPluginWorker,
        infra::database::plugin_jobs::SqlitePluginJobStore,
        processing::workers::plugins,
    };
    use std::path::Path;

    let executable = std::env::current_exe()?;
    let root = executable
        .parent()
        .and_then(Path::parent)
        .ok_or("missing Cargo profile directory")?;
    let bundle = BundledPluginWorker::new(root.to_path_buf());
    let module = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../sdk/plugins/v1/examples/wit-preview-check/target/wasm32-unknown-unknown/release/preview-check.component.wasm",
    ))?;
    let fixture = ApprovalFixture::install(Some(("wit-preview-check-v1", &module))).await?;
    fixture.enable_preview().await?;
    let pool = fixture.preview.fixture.pool.clone();
    let jobs = Arc::new(SqlitePluginJobStore(pool.clone()));
    let enqueue = || async {
        fixture
            .service
            .enqueue_wit_preview(
                jobs.as_ref(),
                fixture.preview.fixture.ledger.clone(),
                &fixture.preview,
                fixture.attempt().await?,
            )
            .await
    };
    let stale = enqueue().await?.ok_or("missing stale job")?;
    fixture
        .service
        .disable(&fixture.review.catalog_id, &fixture.review.plugin_id)
        .await?;
    fixture.enable_thumbnail_trigger().await?;
    tokio::time::sleep(Duration::from_millis(2)).await;
    let catalog = &fixture.preview.fixture;
    catalog
        .ledger
        .execute(LedgerCommand::RegenerateThumbnail {
            asset_id: "asset".into(),
        })
        .await?;
    let ticket = catalog
        .processing
        .begin(ProcessingKind::Thumbnail, "asset")
        .await?
        .ok_or("native thumbnail lease")?;
    let path = format!("asset.{}.webp", ticket.lease_id);
    tokio::fs::write(
        catalog.data.path().join("thumbnails").join(&path),
        &fixture.preview.encoded,
    )
    .await?;
    assert!(
        catalog
            .ledger
            .commit_processing(
                &ticket,
                ProcessingResult::Thumbnail {
                    thumbnail: Some(PublishedThumbnail {
                        path,
                        content_digest: *blake3::hash(&fixture.preview.encoded).as_bytes()
                    }),
                    preview_path: None,
                    metadata: None,
                    unsupported_reason: None,
                }
            )
            .await?
    );
    // The native commit has already happened and the live receiver has no events.
    let (hints, events) = tokio::sync::broadcast::channel(1);
    drop(hints);
    let trigger_shutdown = CancellationToken::new();
    let fixture = Arc::new(fixture);
    let trigger_fixture = fixture.clone();
    let trigger_jobs = jobs.clone();
    let trigger_cancellation = trigger_shutdown.clone();
    let mut unavailable = true;
    let trigger = tokio::spawn(plugins::reconcile_thumbnails(
        events,
        trigger_shutdown.clone(),
        jobs.clone(),
        move |asset_id, path, published_at_ms| {
            let unavailable = std::mem::take(&mut unavailable);
            let fixture = trigger_fixture.clone();
            let jobs = trigger_jobs.clone();
            let cancellation = trigger_cancellation.clone();
            async move {
                if unavailable {
                    return Err(AppError::Generic("Temporary admission failure".into()));
                }
                fixture
                    .service
                    .enqueue_thumbnail_publication(
                        jobs.as_ref(),
                        fixture.preview.fixture.ledger.as_ref(),
                        &asset_id,
                        &path,
                        published_at_ms,
                        &cancellation,
                    )
                    .await
            }
        },
    ));
    let triggered = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let current = sqlx::query_scalar::<_, String>(
                "SELECT id FROM plugin_worker_jobs WHERE background = 1
                    AND NOT EXISTS (SELECT 1 FROM plugin_thumbnail_publications)",
            )
            .fetch_optional(&pool)
            .await?;
            if let Some(current) = current {
                break Ok::<_, sqlx::Error>(current);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    trigger_shutdown.cancel();
    trigger.await?;
    let current = triggered??;
    assert_ne!(current, stale);

    let shutdown = CancellationToken::new();
    let budget = Arc::new(ProcessingBudget::new(1));
    let native = budget
        .acquire(WorkerKind::Thumbnails, &shutdown)
        .await
        .ok_or("native permit")?;
    let worker_budget = budget.clone();
    let worker_shutdown = shutdown.clone();
    let runner = tokio::spawn(async move {
        plugins::run(
            jobs.clone(),
            worker_budget,
            worker_shutdown,
            move |lease, cancellation| {
                let fixture = fixture.clone();
                let bundle = bundle.clone();
                let jobs = jobs.clone();
                async move {
                    let outcome = async {
                        let worker = fixture
                            .service
                            .prepare_signed_worker(
                                fixture.preview.fixture.ledger.clone(),
                                &fixture.preview.storage,
                                plugins::attempt(&lease, cancellation.clone()),
                            )
                            .await?;
                        plugins::execute_wit_preview(&bundle, worker, || {}).await
                    }
                    .await;
                    plugins::finish(
                        &fixture.service,
                        jobs.as_ref(),
                        &lease,
                        outcome,
                        &cancellation,
                    )
                    .await?;
                    Ok(())
                }
            },
        )
        .await;
    });
    let observed = tokio::time::timeout(Duration::from_secs(20), async {
        while budget.snapshot().waiting == 0 {
            tokio::task::yield_now().await;
        }
        let claimed: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM plugin_worker_jobs WHERE lease_id IS NOT NULL",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(claimed, 0);
        drop(native);
        loop {
            let state: String =
                sqlx::query_scalar("SELECT state FROM plugin_worker_jobs WHERE id = ?")
                    .bind(&current)
                    .fetch_one(&pool)
                    .await?;
            if state != "pending" {
                break Ok::<_, sqlx::Error>(state);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    shutdown.cancel();
    runner.await?;
    assert_eq!(observed??, "succeeded");
    let stale_state: String =
        sqlx::query_scalar("SELECT state FROM plugin_worker_jobs WHERE id = ?")
            .bind(stale)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stale_state, "obsolete");
    let signature: String = sqlx::query_scalar(
        "SELECT json_extract(value_json, '$.signature') FROM plugin_derived_results",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(signature, "RIFFWEBP");
    assert_eq!(budget.snapshot().active, 0);
    Ok(())
}

#[tokio::test]
async fn plugin_jobs_revocation_between_execution_and_publication_discards_result() -> TestResult {
    use crate::infra::database::plugin_jobs::SqlitePluginJobStore;

    let fixture = ApprovalFixture::install(Some((
        "wit-preview-check-v1",
        &wat::parse_str("(component)")?,
    )))
    .await?;
    fixture.enable_preview().await?;
    let pool = &fixture.preview.fixture.pool;
    let jobs = SqlitePluginJobStore(pool.clone());
    fixture
        .service
        .enqueue_wit_preview(
            &jobs,
            fixture.preview.fixture.ledger.clone(),
            &fixture.preview,
            fixture.attempt().await?,
        )
        .await?
        .ok_or("missing job")?;
    let lease = jobs.claim().await?.ok_or("missing lease")?;
    let other = PluginService::new(Arc::new(
        SqlitePluginRegistry::open(&registry_path(&fixture.preview)).await?,
    ));
    other.revoke_publisher(fixture.publisher.clone()).await?;
    assert!(
        fixture
            .service
            .publish_wit_preview(&jobs, &lease, *b"RIFFWEBP")
            .await?
    );
    let state: String = sqlx::query_scalar("SELECT state FROM plugin_worker_jobs")
        .fetch_one(pool)
        .await?;
    let results: i64 = sqlx::query_scalar("SELECT count(*) FROM plugin_derived_results")
        .fetch_one(pool)
        .await?;
    assert_eq!(state, "obsolete");
    assert_eq!(results, 0);
    Ok(())
}

#[tokio::test]
async fn plugin_preview_approval_rejects_old_lease_after_reenable_and_revocation() -> TestResult {
    let fixture = ApprovalFixture::new().await?;
    fixture.enable_preview().await?;
    let queued = fixture.attempt().await?;
    let prepared = fixture.prepare(fixture.attempt().await?).await?;
    let (_, mut old) = fixture
        .prepare(fixture.attempt().await?)
        .await?
        .admit_launch()
        .await?;
    let other_registry =
        Arc::new(SqlitePluginRegistry::open(&registry_path(&fixture.preview)).await?);
    let other_service = PluginService::new(other_registry);
    other_service
        .disable(&fixture.review.catalog_id, &fixture.review.plugin_id)
        .await?;
    fixture.enable_preview().await?;
    assert!(matches!(
        fixture.prepare(queued).await,
        Err(AppError::Forbidden(_))
    ));
    assert!(matches!(
        prepared.admit_launch().await,
        Err(AppError::Forbidden(_))
    ));
    assert!(matches!(
        old.read(old.offer().handle, 0, 4).await,
        Err(AppError::Forbidden(_))
    ));

    let (_, mut current) = fixture
        .prepare(fixture.attempt().await?)
        .await?
        .admit_launch()
        .await?;
    assert_eq!(current.read(current.offer().handle, 0, 4).await?, b"RIFF");
    other_service
        .revoke_publisher(fixture.publisher.clone())
        .await?;
    assert!(matches!(
        current.read(current.offer().handle, 0, 4).await,
        Err(AppError::Forbidden(_))
    ));
    Ok(())
}

struct DisableDuringRead<'a>(&'a ApprovalFixture);

#[async_trait]
impl PluginPreviewStorage for DisableDuringRead<'_> {
    async fn read_thumbnail(&self, file_name: &str) -> AppResult<Vec<u8>> {
        let fixture = self.0;
        tokio::time::timeout(
            Duration::from_secs(2),
            fixture
                .service
                .disable(&fixture.review.catalog_id, &fixture.review.plugin_id),
        )
        .await
        .map_err(|_| {
            AppError::Internal("Preview held registry lock during storage read".into())
        })??;
        fixture.preview.read_thumbnail(file_name).await
    }
}

#[tokio::test]
async fn plugin_preview_approval_is_checked_again_after_cache_io() -> TestResult {
    let fixture = ApprovalFixture::new().await?;
    fixture.enable_preview().await?;
    let result = fixture
        .service
        .prepare_signed_worker(
            fixture.preview.fixture.ledger.clone(),
            &DisableDuringRead(&fixture),
            fixture.attempt().await?,
        )
        .await;
    assert!(matches!(result, Err(AppError::Forbidden(_))));
    Ok(())
}

#[tokio::test]
async fn plugin_preview_approval_does_not_admit_a_package_without_a_signed_module() -> TestResult {
    let fixture = ApprovalFixture::install(None).await?;
    fixture.enable_preview().await?;
    assert!(matches!(
        fixture.prepare(fixture.attempt().await?).await,
        Err(AppError::Forbidden(_))
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "build the standalone mundam-runtime-probe helper first"]
async fn plugin_preview_approval_reaches_supervised_helper_and_fences_revocation() -> TestResult {
    use mundam_runtime_transport::{preview::with_state, supervised::run_with_preview, Outcome};
    use std::{future, io, path::Path};

    let helper = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sdk/plugins/runtime-probe/target/debug")
        .join(format!(
            "mundam-runtime-probe{}",
            std::env::consts::EXE_SUFFIX
        ))
        .canonicalize()?;
    let fixture = ApprovalFixture::new().await?;
    fixture.enable_preview().await?;
    let directory = fixture.preview.fixture.data.path().canonicalize()?;

    let (module, mut preview) = fixture
        .prepare(fixture.attempt().await?)
        .await?
        .admit_launch()
        .await?;
    let offer = preview.offer();
    let outcome = run_with_preview(
        &helper,
        &directory,
        &module,
        u32::try_from(offer.byte_count)?,
        Duration::from_secs(2),
        future::pending(),
        with_state(&mut preview, |preview, request| {
            Box::pin(async move {
                let handle = preview.offer().handle;
                preview
                    .read(handle, request.offset as usize, request.length as usize)
                    .await
                    .map(<[u8]>::to_vec)
                    .map_err(io::Error::other)
            })
        }),
    )
    .await?;
    assert_eq!(outcome, Outcome::Completed(i32::from_le_bytes(*b"RIFF")));

    let (module, mut preview) = fixture
        .prepare(fixture.attempt().await?)
        .await?
        .admit_launch()
        .await?;
    let offer = preview.offer();
    let other_registry =
        Arc::new(SqlitePluginRegistry::open(&registry_path(&fixture.preview)).await?);
    let other_service = PluginService::new(other_registry);
    let mut approved_reads = 0;
    let outcome = run_with_preview(
        &helper,
        &directory,
        &module,
        u32::try_from(offer.byte_count)?,
        Duration::from_secs(2),
        future::pending(),
        with_state(
            (
                &mut preview,
                &mut approved_reads,
                &other_service,
                &fixture.publisher,
            ),
            |state, request| {
                Box::pin(async move {
                    let (preview, approved_reads, other_service, publisher) = state;
                    if request.offset != 0 {
                        other_service
                            .revoke_publisher((*publisher).clone())
                            .await
                            .map_err(io::Error::other)?;
                    }
                    let handle = preview.offer().handle;
                    let bytes = preview
                        .read(handle, request.offset as usize, request.length as usize)
                        .await
                        .map_err(|error| match error {
                            AppError::Forbidden(_) => {
                                io::Error::new(io::ErrorKind::PermissionDenied, error)
                            }
                            _ => io::Error::other(error),
                        })?;
                    **approved_reads += 1;
                    Ok(bytes.to_vec())
                })
            },
        ),
    )
    .await;
    assert_eq!(approved_reads, 1);
    assert!(matches!(outcome, Err(error) if error.kind() == io::ErrorKind::PermissionDenied));
    Ok(())
}

#[tokio::test]
#[ignore = "build the component-proof helper and generate the WIT component first"]
async fn plugin_preview_approval_executes_the_signed_wit_component() -> TestResult {
    use mundam_runtime_transport::{preview::with_state, Outcome};
    use std::{future, io, path::Path};

    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sdk/plugins");
    let helper = sdk
        .join("runtime-probe/target/debug")
        .join(format!(
            "mundam-runtime-probe{}",
            std::env::consts::EXE_SUFFIX
        ))
        .canonicalize()?;
    let component = tokio::fs::read(sdk.join(
        "v1/examples/wit-preview-check/target/wasm32-unknown-unknown/release/preview-check.component.wasm"
    )).await?;
    let fixture = ApprovalFixture::install(Some(("wit-preview-check-v1", &component))).await?;
    fixture.enable_preview().await?;
    #[cfg(not(windows))]
    let directory = fixture.preview.fixture.data.path().canonicalize()?;
    #[cfg(windows)]
    let lpac = {
        let staged = mundam_runtime_transport::windows::LpacHelper::stage(helper.clone()).await?;
        let result = fixture
            .prepare(fixture.attempt().await?)
            .await?
            .execute_lpac(&staged)
            .await?;
        assert_eq!(result, Outcome::ComponentCompleted(*b"RIFFWEBP"));
        staged
    };
    let other_registry =
        Arc::new(SqlitePluginRegistry::open(&registry_path(&fixture.preview)).await?);
    let other_service = PluginService::new(other_registry);

    for revoke in [false, true] {
        let (module, mut preview) = fixture
            .prepare(fixture.attempt().await?)
            .await?
            .admit_launch()
            .await?;
        assert_eq!(module, component);
        let offer = preview.offer();
        let mut approved_ranges = Vec::new();
        let broker = with_state(
            (
                &mut preview,
                &mut approved_ranges,
                &other_service,
                &fixture.publisher,
                revoke,
            ),
            |state, request| {
                Box::pin(async move {
                    let (preview, approved_ranges, other_service, publisher, revoke) = state;
                    if *revoke && request.offset == 8 {
                        other_service
                            .revoke_publisher((*publisher).clone())
                            .await
                            .map_err(io::Error::other)?;
                    }
                    let handle = preview.offer().handle;
                    let bytes = preview
                        .read(handle, request.offset as usize, request.length as usize)
                        .await
                        .map_err(|error| match error {
                            AppError::Forbidden(_) => {
                                io::Error::new(io::ErrorKind::PermissionDenied, error)
                            }
                            _ => io::Error::other(error),
                        })?;
                    approved_ranges.push((request.offset, request.length));
                    Ok(bytes.to_vec())
                })
            },
        );
        let size = u32::try_from(offer.byte_count)?;
        #[cfg(windows)]
        let outcome = lpac
            .run_preview(
                &module,
                size,
                Instant::now() + Duration::from_secs(5),
                future::pending(),
                broker,
            )
            .await;
        #[cfg(not(windows))]
        let outcome = mundam_runtime_transport::supervised::run_with_preview(
            &helper,
            &directory,
            &module,
            size,
            Duration::from_secs(2),
            future::pending(),
            broker,
        )
        .await;
        if revoke {
            assert!(
                matches!(outcome, Err(error) if error.kind() == io::ErrorKind::PermissionDenied)
            );
            assert_eq!(approved_ranges, [(0, 4)]);
        } else {
            assert_eq!(outcome?, Outcome::ComponentCompleted(*b"RIFFWEBP"));
            assert_eq!(approved_ranges, [(0, 4), (8, 4)]);
        }
    }
    Ok(())
}
