use super::*;
use crate::core::imports::staging::{UploadState, LIMITS};
use serde_json::json;
use sha2::{Digest, Sha256};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn full_staging_preserves_confirmed_parts_and_accepts_retry() -> TestResult {
    let directory = tempfile::tempdir()?;
    let options = SqliteConnectOptions::new()
        .filename(directory.path().join(DATABASE_NAME))
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Full);
    // SQLite's page limit belongs to the connection that writes the part.
    let pool = staging_pool_options()
        .max_connections(1)
        .connect_with(options)
        .await?;
    sqlx::raw_sql(include_str!("schema.sql"))
        .execute(&pool)
        .await?;
    let staging = SqliteImportStaging(pool.clone());
    let owner = UploadOwner {
        catalog_id: "catalog",
        client_id: "client",
    };
    let manifest = serde_json::from_value::<ImportManifest>(json!({
        "items": [{"itemId": "image", "fileName": "image.png", "byteLength": 2 * PART_BYTES}]
    }))?
    .normalize(&LIMITS)?;
    let canonical = serde_json::to_string(&manifest)?;
    let batch = staging
        .reserve(&owner, "space", &canonical, &manifest, "folder")
        .await?;
    let bytes = vec![7; PART_BYTES];
    let digest = format!("{:x}", Sha256::digest(&bytes));
    staging
        .store(&owner, &batch.batch_id, "image", 0, &digest, &bytes)
        .await?;

    let pages: i64 = sqlx::query_scalar("PRAGMA page_count")
        .fetch_one(&pool)
        .await?;
    sqlx::query(&format!("PRAGMA max_page_count = {pages}"))
        .execute(&pool)
        .await?;
    assert!(matches!(
        staging
            .store(&owner, &batch.batch_id, "image", 1, &digest, &bytes)
            .await,
        Err(UploadError::DiskFull)
    ));
    let receipt = staging.receipt(&owner, &batch.batch_id, None, None).await?;
    assert_eq!(receipt.state, UploadState::Receiving);
    assert_eq!(receipt.confirmed_parts.len(), 1);
    assert_eq!(receipt.confirmed_parts[0].part_number, 0);

    let new_limit: i64 = sqlx::query_scalar("PRAGMA max_page_count")
        .fetch_one(&pool)
        .await?;
    assert!(new_limit > pages);
    staging
        .store(&owner, &batch.batch_id, "image", 1, &digest, &bytes)
        .await?;
    let receipt = staging.receipt(&owner, &batch.batch_id, None, None).await?;
    assert_eq!(receipt.state, UploadState::Ready);
    assert_eq!(receipt.confirmed_parts.len(), 2);
    assert_eq!(receipt.confirmed_parts[1].part_number, 1);
    pool.close().await;
    Ok(())
}
