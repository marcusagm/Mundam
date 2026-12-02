use super::*;
use crate::{
    core::{
        ledger::{command::LedgerCommand, port::TransactionalAssetLedger},
        plugins::derived_data::PluginDerivedDataLedger,
        processing::{ProcessingKind, ProcessingRepository, ProcessingResult, PublishedThumbnail},
    },
    processing::workers::test_support::{ProcessingFixture, TestResult},
};

async fn setup(
) -> Result<(ProcessingFixture, SqlitePluginJobStore, PluginPreviewJob), Box<dyn std::error::Error>>
{
    seed(ProcessingFixture::new().await?).await
}

async fn seed(
    fixture: ProcessingFixture,
) -> Result<(ProcessingFixture, SqlitePluginJobStore, PluginPreviewJob), Box<dyn std::error::Error>>
{
    fixture.asset("asset", None).await?;
    let ticket = fixture
        .processing
        .begin(ProcessingKind::Thumbnail, "asset")
        .await?
        .ok_or("missing thumbnail attempt")?;
    assert!(
        fixture
            .ledger
            .commit_processing(
                &ticket,
                ProcessingResult::Thumbnail {
                    thumbnail: Some(PublishedThumbnail {
                        path: format!("asset.{}.webp", ticket.lease_id),
                        content_digest: [7; 32]
                    }),
                    preview_path: None,
                    metadata: None,
                    unsupported_reason: None,
                }
            )
            .await?
    );
    let work = PluginPreviewJob {
        approval: PluginPreviewApproval {
            catalog_id: fixture.ledger.plugin_catalog_id().await?,
            plugin_id: "org.example.reference".into(),
            publisher_fingerprint: [1; 32],
            package_digest: [2; 32],
            activation_epoch: "epoch".into(),
            background: false,
        },
        worker_id: "check-preview".into(),
        asset_id: "asset".into(),
        source_revision: fixture
            .ledger
            .plugin_preview_source("asset")
            .await?
            .ok_or("missing source")?
            .revision,
    };
    let store = SqlitePluginJobStore(fixture.pool.clone());
    Ok((fixture, store, work))
}

async fn expire(fixture: &ProcessingFixture) -> AppResult<()> {
    sqlx::query(
        "UPDATE plugin_worker_jobs SET lease_expires_at = unixepoch() WHERE lease_id IS NOT NULL",
    )
    .execute(&fixture.pool)
    .await?;
    Ok(())
}

async fn state(fixture: &ProcessingFixture) -> AppResult<(String, i64)> {
    Ok(
        sqlx::query_as("SELECT state, attempts FROM plugin_worker_jobs")
            .fetch_one(&fixture.pool)
            .await?,
    )
}

#[tokio::test]
async fn plugin_jobs_recover_expired_owners_and_reject_late_completion() -> TestResult {
    let (fixture, store, work) = setup().await?;
    let id = store.enqueue(&work, None).await?.ok_or("missing job")?;
    assert_eq!(
        store.enqueue(&work, None).await?.as_deref(),
        Some(id.as_str())
    );
    let first = store.claim().await?.ok_or("missing initial lease")?;
    assert!(!store.has_due_work().await?);
    expire(&fixture).await?;
    assert!(
        !store
            .finish(
                &first,
                PluginJobFinish::Succeeded(PluginWorkerResult::PreviewSignature)
            )
            .await?
    );
    let restarted = SqlitePluginJobStore(fixture.pool.clone());
    let second = restarted.claim().await?.ok_or("missing recovered lease")?;
    assert_eq!(first.job_id, second.job_id);
    assert_ne!(first.lease_id, second.lease_id);
    assert!(
        !restarted
            .finish(
                &first,
                PluginJobFinish::Succeeded(PluginWorkerResult::PreviewSignature)
            )
            .await?
    );
    assert!(
        restarted
            .finish(&second, PluginJobFinish::Interrupted)
            .await?
    );
    assert_eq!(state(&fixture).await?, ("pending".into(), 1));
    let third = restarted.claim().await?.ok_or("missing released lease")?;
    assert!(
        restarted
            .finish(
                &third,
                PluginJobFinish::Retry(crate::core::plugins::jobs::PluginJobIssue::TimedOut)
            )
            .await?
    );
    assert!(!restarted.has_due_work().await?);
    sqlx::query("UPDATE plugin_worker_jobs SET next_attempt_at = unixepoch()")
        .execute(&fixture.pool)
        .await?;
    restarted.claim().await?.ok_or("missing final lease")?;
    expire(&fixture).await?;
    assert!(restarted.claim().await?.is_none());
    assert_eq!(state(&fixture).await?, ("failed".into(), 3));
    Ok(())
}

#[tokio::test]
async fn plugin_jobs_activity_reports_only_current_identity_and_safe_issue_codes() -> TestResult {
    use crate::core::plugins::jobs::PluginJobIssue;

    let (fixture, store, work) = setup().await?;
    store
        .enqueue(&work, None)
        .await?
        .ok_or("missing activity job")?;
    let mut scopes = [PluginWorkerActivityScope {
        plugin_id: work.approval.plugin_id.clone(),
        activation_epoch: work.approval.activation_epoch.clone(),
        package_digest: "02".repeat(32),
        publisher_fingerprint: "01".repeat(32),
        background: false,
    }];
    assert_eq!(store.activity(&scopes).await?[0].queued, 1);
    let lease = store.claim().await?.ok_or("missing activity lease")?;
    assert_eq!(store.activity(&scopes).await?[0].running, 1);
    assert!(
        store
            .finish(&lease, PluginJobFinish::Retry(PluginJobIssue::TimedOut))
            .await?
    );
    sqlx::query("UPDATE plugin_worker_jobs SET next_attempt_at = unixepoch() + 120")
        .execute(&fixture.pool)
        .await?;
    let snapshot = store.activity(&scopes).await?;
    assert_eq!(snapshot[0].retrying, 1);
    assert_eq!(snapshot[0].last_issue.as_deref(), Some("timed_out"));
    sqlx::query("UPDATE plugin_worker_jobs SET next_attempt_at = unixepoch()")
        .execute(&fixture.pool)
        .await?;
    let lease = store.claim().await?.ok_or("missing retry activity lease")?;
    assert!(
        store
            .finish(
                &lease,
                PluginJobFinish::Failed(PluginJobIssue::ResourceLimit)
            )
            .await?
    );
    let snapshot = store.activity(&scopes).await?;
    assert_eq!(snapshot[0].failed, 1);
    assert_eq!(snapshot[0].last_issue.as_deref(), Some("resource_limit"));
    let serialized = serde_json::to_value(&snapshot[0])?;
    assert_eq!(serialized.as_object().map(serde_json::Map::len), Some(9));
    assert!(serialized.get("assetId").is_none());
    scopes[0].activation_epoch = "new-epoch".into();
    assert!(store.activity(&scopes).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn plugin_jobs_recover_reservations_from_reopened_catalog() -> TestResult {
    let (fixture, store, work) = seed(ProcessingFixture::with_persistent_catalog().await?).await?;
    store.enqueue(&work, None).await?.ok_or("missing job")?;
    let original = store.claim().await?.ok_or("missing original lease")?;
    expire(&fixture).await?;
    let catalog_path = fixture.data.path().join("catalog.sqlite");
    fixture.pool.close().await;
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(&catalog_path))
        .await?;
    let restarted = SqlitePluginJobStore(pool.clone());
    let publication = restarted
        .next_thumbnail_publication()
        .await?
        .ok_or("missing persisted publication")?;
    assert_eq!(publication.asset_id, work.asset_id);
    restarted
        .acknowledge_thumbnail_publication(&publication)
        .await?;
    assert!(restarted.next_thumbnail_publication().await?.is_none());
    let recovered = restarted.claim().await?.ok_or("missing recovered lease")?;
    assert_eq!(original.job_id, recovered.job_id);
    assert_ne!(original.lease_id, recovered.lease_id);
    assert!(
        !restarted
            .finish(
                &original,
                PluginJobFinish::Succeeded(PluginWorkerResult::PreviewSignature)
            )
            .await?
    );
    assert!(
        restarted
            .finish(
                &recovered,
                PluginJobFinish::Succeeded(PluginWorkerResult::PreviewSignature)
            )
            .await?
    );
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn plugin_jobs_commit_result_and_receipt_together() -> TestResult {
    let (fixture, store, work) = setup().await?;
    store.enqueue(&work, None).await?.ok_or("missing job")?;
    let lease = store.claim().await?.ok_or("missing lease")?;
    sqlx::query(
        "CREATE TRIGGER reject_receipt BEFORE UPDATE OF state ON plugin_worker_jobs
        WHEN NEW.state = 'succeeded' BEGIN SELECT RAISE(ABORT, 'fixture commit fault'); END",
    )
    .execute(&fixture.pool)
    .await?;
    assert!(store
        .finish(
            &lease,
            PluginJobFinish::Succeeded(PluginWorkerResult::PreviewSignature)
        )
        .await
        .is_err());
    assert_eq!(state(&fixture).await?, ("pending".into(), 1));
    let results: i64 = sqlx::query_scalar("SELECT count(*) FROM plugin_derived_results")
        .fetch_one(&fixture.pool)
        .await?;
    assert_eq!(results, 0);
    sqlx::query("DROP TRIGGER reject_receipt")
        .execute(&fixture.pool)
        .await?;
    assert!(
        store
            .finish(
                &lease,
                PluginJobFinish::Succeeded(PluginWorkerResult::PreviewSignature)
            )
            .await?
    );
    assert!(
        !store
            .finish(
                &lease,
                PluginJobFinish::Succeeded(PluginWorkerResult::PreviewSignature)
            )
            .await?
    );
    assert_eq!(state(&fixture).await?, ("succeeded".into(), 1));
    let signature: String = sqlx::query_scalar(
        "SELECT json_extract(value_json, '$.signature') FROM plugin_derived_results",
    )
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(signature, "RIFFWEBP");
    assert!(!store.has_due_work().await?);
    Ok(())
}

#[tokio::test]
async fn plugin_jobs_retire_stale_source_without_writing_a_result() -> TestResult {
    let (fixture, store, work) = setup().await?;
    store.enqueue(&work, None).await?.ok_or("missing job")?;
    let lease = store.claim().await?.ok_or("missing lease")?;
    fixture
        .ledger
        .execute(LedgerCommand::RegenerateThumbnail {
            asset_id: work.asset_id.clone(),
        })
        .await?;
    assert!(
        store
            .finish(
                &lease,
                PluginJobFinish::Succeeded(PluginWorkerResult::PreviewSignature)
            )
            .await?
    );
    assert_eq!(state(&fixture).await?, ("obsolete".into(), 1));
    assert!(store.enqueue(&work, None).await?.is_none());
    let results: i64 = sqlx::query_scalar("SELECT count(*) FROM plugin_derived_results")
        .fetch_one(&fixture.pool)
        .await?;
    assert_eq!(results, 0);
    Ok(())
}

#[tokio::test]
async fn plugin_jobs_purge_invalidates_an_in_flight_result() -> TestResult {
    use crate::core::plugins::{
        asset_data::PluginAssetDataLedger, data_management::StoredPluginOwner,
    };

    let (fixture, store, mut work) = setup().await?;
    store
        .enqueue(&work, None)
        .await?
        .ok_or("missing first job")?;
    let first = store.claim().await?.ok_or("missing first lease")?;
    assert!(
        store
            .finish(
                &first,
                PluginJobFinish::Succeeded(PluginWorkerResult::PreviewSignature)
            )
            .await?
    );
    work.approval.activation_epoch = "new-epoch".into();
    store.enqueue(&work, None).await?.ok_or("missing new job")?;
    let active = store.claim().await?.ok_or("missing active lease")?;
    let owner = StoredPluginOwner {
        plugin_id: work.approval.plugin_id.clone(),
        publisher_fingerprint: "01".repeat(32),
    };
    let review = fixture.ledger.review_stored_plugin_data(&owner).await?;
    assert!(
        fixture
            .ledger
            .purge_stored_plugin_data(&owner, &review.revision)
            .await?
    );
    assert!(
        !store
            .finish(
                &active,
                PluginJobFinish::Succeeded(PluginWorkerResult::PreviewSignature)
            )
            .await?
    );
    let prior = store
        .next_thumbnail_publication()
        .await?
        .ok_or("missing publication")?;
    work.approval.background = true;
    assert!(store
        .enqueue(&work, Some(prior.published_at_ms))
        .await?
        .is_none());
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM plugin_derived_results")
        .fetch_one(&fixture.pool)
        .await?;
    assert_eq!(remaining, 0);
    Ok(())
}

#[tokio::test]
async fn plugin_jobs_acknowledging_an_old_publication_preserves_its_replacement() -> TestResult {
    let (fixture, store, work) = setup().await?;
    let previous = store
        .next_thumbnail_publication()
        .await?
        .ok_or("missing initial publication")?;
    fixture
        .ledger
        .execute(LedgerCommand::RegenerateThumbnail {
            asset_id: work.asset_id,
        })
        .await?;
    let ticket = fixture
        .processing
        .begin(ProcessingKind::Thumbnail, "asset")
        .await?
        .ok_or("missing replacement attempt")?;
    let file_name = format!("asset.{}.webp", ticket.lease_id);
    assert!(
        fixture
            .ledger
            .commit_processing(
                &ticket,
                ProcessingResult::Thumbnail {
                    thumbnail: Some(PublishedThumbnail {
                        path: file_name.clone(),
                        content_digest: [8; 32]
                    }),
                    preview_path: None,
                    metadata: None,
                    unsupported_reason: None,
                }
            )
            .await?
    );
    store.acknowledge_thumbnail_publication(&previous).await?;
    let replacement = store
        .next_thumbnail_publication()
        .await?
        .ok_or("replacement was lost")?;
    assert_eq!(replacement.file_name, file_name);
    store
        .acknowledge_thumbnail_publication(&replacement)
        .await?;
    assert!(store.next_thumbnail_publication().await?.is_none());
    Ok(())
}
