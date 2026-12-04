//! SQLite lease ownership and transactional result publication for plugin preview work.

use super::{plugin_data_management::catalog_id, plugin_derived_data};
use crate::core::{
    plugins::{
        derived_data::{
            PluginDerivedResultKey, PluginPreviewRevision, IMAGE_HISTOGRAM_RESULT_ID,
            IMAGE_HISTOGRAM_SCHEMA_VERSION,
        },
        jobs::{
            PluginJobFinish, PluginJobLease, PluginJobStore, PluginPreviewJob,
            PluginPreviewJobState, PluginWorkerActivity, PluginWorkerActivityScope,
            PluginWorkerResult, ThumbnailPublication,
        },
        preview_access::PluginPreviewApproval,
    },
    AppError, AppResult,
};
use async_trait::async_trait;
use serde_json::{json, Map};
use sqlx::{FromRow, SqliteConnection, SqlitePool};
use uuid::Uuid;

/// Claims durable work from the active asset catalog, independent of the desktop adapter.
pub(crate) struct SqlitePluginJobStore(pub SqlitePool);

const IS_DUE: &str = "state = 'pending' AND next_attempt_at <= unixepoch()
    AND (lease_expires_at IS NULL OR lease_expires_at <= unixepoch())";
const LEASE_SECONDS: i64 = 30;
const MAX_PENDING: i64 = 256;

mod activity;

#[derive(FromRow)]
struct JobRow {
    id: String,
    asset_id: String,
    plugin_id: String,
    worker_id: String,
    publisher_fingerprint: Vec<u8>,
    package_digest: Vec<u8>,
    activation_epoch: String,
    background: bool,
    source_revision: Vec<u8>,
    lease_id: String,
    attempts: i64,
}

impl JobRow {
    fn into_lease(self, catalog_id: String) -> AppResult<PluginJobLease> {
        let parse_digest = |bytes: Vec<u8>| {
            bytes
                .try_into()
                .map_err(|_| AppError::Internal("Invalid stored plugin job identity".into()))
        };
        Ok(PluginJobLease {
            job_id: self.id,
            lease_id: self.lease_id,
            work: PluginPreviewJob {
                approval: PluginPreviewApproval {
                    catalog_id,
                    plugin_id: self.plugin_id,
                    publisher_fingerprint: parse_digest(self.publisher_fingerprint)?,
                    package_digest: parse_digest(self.package_digest)?,
                    activation_epoch: self.activation_epoch,
                    background: self.background,
                },
                worker_id: self.worker_id,
                asset_id: self.asset_id,
                source_revision: PluginPreviewRevision(parse_digest(self.source_revision)?),
            },
        })
    }
}

#[async_trait]
impl PluginJobStore for SqlitePluginJobStore {
    async fn preview_state(
        &self,
        work: &PluginPreviewJob,
        include_background: bool,
    ) -> AppResult<Option<PluginPreviewJobState>> {
        let mut transaction = self.0.begin().await?;
        if catalog_id(&mut transaction).await? != work.approval.catalog_id {
            return Ok(None);
        }
        let state: Option<String> = sqlx::query_scalar(
            "SELECT state FROM plugin_worker_jobs WHERE asset_id = ? AND plugin_id = ?
             AND worker_id = ? AND publisher_fingerprint = ? AND package_digest = ?
             AND activation_epoch = ? AND source_revision = ? AND (background = 0 OR ?)",
        )
        .bind(&work.asset_id)
        .bind(&work.approval.plugin_id)
        .bind(&work.worker_id)
        .bind(work.approval.publisher_fingerprint.as_slice())
        .bind(work.approval.package_digest.as_slice())
        .bind(&work.approval.activation_epoch)
        .bind(work.source_revision.0.as_slice())
        .bind(include_background)
        .fetch_optional(&mut *transaction)
        .await?;
        transaction.commit().await?;
        match state.as_deref() {
            Some("pending") => Ok(Some(PluginPreviewJobState::Pending)),
            Some("succeeded") => Ok(Some(PluginPreviewJobState::Succeeded)),
            Some("failed" | "obsolete") => Ok(Some(PluginPreviewJobState::Failed)),
            None => Ok(None),
            Some(_) => Err(AppError::Internal("Invalid stored plugin job state".into())),
        }
    }

    async fn activity(
        &self,
        scopes: &[PluginWorkerActivityScope],
    ) -> AppResult<Vec<PluginWorkerActivity>> {
        activity::summarize(&self.0, scopes).await
    }

    async fn next_thumbnail_publication(&self) -> AppResult<Option<ThumbnailPublication>> {
        let row: Option<(String, String, i64)> = sqlx::query_as(
            "SELECT asset_id, file_name, published_at_ms FROM plugin_thumbnail_publications
             ORDER BY published_at_ms, asset_id LIMIT 1",
        )
        .fetch_optional(&self.0)
        .await?;
        Ok(row.map(
            |(asset_id, file_name, published_at_ms)| ThumbnailPublication {
                asset_id,
                file_name,
                published_at_ms,
            },
        ))
    }

    async fn acknowledge_thumbnail_publication(
        &self,
        publication: &ThumbnailPublication,
    ) -> AppResult<()> {
        sqlx::query("DELETE FROM plugin_thumbnail_publications WHERE asset_id = ? AND file_name = ? AND published_at_ms = ?")
            .bind(&publication.asset_id).bind(&publication.file_name).bind(publication.published_at_ms)
            .execute(&self.0).await?;
        Ok(())
    }

    async fn enqueue(
        &self,
        work: &PluginPreviewJob,
        published_at_ms: Option<i64>,
    ) -> AppResult<Option<String>> {
        let mut transaction = self.0.begin_with("BEGIN IMMEDIATE").await?;
        if catalog_id(&mut transaction).await? != work.approval.catalog_id
            || !current_image(&mut transaction, work).await?
        {
            return Ok(None);
        }
        if let Some(published_at_ms) = published_at_ms {
            let purged: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM plugin_thumbnail_purge_cutoffs
                 WHERE plugin_id = ? AND publisher_fingerprint = lower(hex(?)) AND purged_at_ms >= ?)",
            ).bind(&work.approval.plugin_id).bind(work.approval.publisher_fingerprint.as_slice())
                .bind(published_at_ms).fetch_one(&mut *transaction).await?;
            if purged {
                return Ok(None);
            }
        }
        let existing = sqlx::query_scalar(
            "SELECT id FROM plugin_worker_jobs WHERE asset_id = ? AND plugin_id = ? AND worker_id = ?
             AND publisher_fingerprint = ? AND package_digest = ? AND activation_epoch = ? AND source_revision = ?",
        )
        .bind(&work.asset_id)
        .bind(&work.approval.plugin_id)
        .bind(&work.worker_id)
        .bind(work.approval.publisher_fingerprint.as_slice())
        .bind(work.approval.package_digest.as_slice())
        .bind(&work.approval.activation_epoch)
        .bind(work.source_revision.0.as_slice())
        .fetch_optional(&mut *transaction)
        .await?;
        if existing.is_some() {
            return Ok(existing);
        }
        let pending: i64 =
            sqlx::query_scalar("SELECT count(*) FROM plugin_worker_jobs WHERE state = 'pending'")
                .fetch_one(&mut *transaction)
                .await?;
        if pending >= MAX_PENDING {
            return Err(AppError::Generic("Plugin worker queue is full".into()));
        }
        let job_id = sqlx::query_scalar(
            "INSERT INTO plugin_worker_jobs (id, asset_id, plugin_id, worker_id, publisher_fingerprint,
                 package_digest, activation_epoch, source_revision, background)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&work.asset_id)
        .bind(&work.approval.plugin_id)
        .bind(&work.worker_id)
        .bind(work.approval.publisher_fingerprint.as_slice())
        .bind(work.approval.package_digest.as_slice())
        .bind(&work.approval.activation_epoch)
        .bind(work.source_revision.0.as_slice())
        .bind(work.approval.background)
        .fetch_one(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(Some(job_id))
    }

    async fn has_due_work(&self) -> AppResult<bool> {
        let statement = format!("SELECT EXISTS (SELECT 1 FROM plugin_worker_jobs WHERE {IS_DUE})");
        Ok(sqlx::query_scalar(&statement).fetch_one(&self.0).await?)
    }

    async fn claim(&self) -> AppResult<Option<PluginJobLease>> {
        let mut transaction = self.0.begin_with("BEGIN IMMEDIATE").await?;
        let retire = format!(
            "UPDATE plugin_worker_jobs SET state = 'failed', lease_id = NULL,
            lease_expires_at = NULL, last_issue = 'lease_expired', issue_at_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
            WHERE {IS_DUE} AND attempts = 3"
        );
        sqlx::query(&retire).execute(&mut *transaction).await?;
        let claim = format!(
            "UPDATE plugin_worker_jobs SET lease_id = ?, lease_expires_at = unixepoch() + ?,
            attempts = attempts + 1,
            last_issue = CASE WHEN lease_expires_at IS NOT NULL THEN 'lease_expired' ELSE last_issue END,
            issue_at_ms = CASE WHEN lease_expires_at IS NOT NULL THEN CAST(unixepoch('subsec') * 1000 AS INTEGER) ELSE issue_at_ms END
            WHERE id = (SELECT id FROM plugin_worker_jobs WHERE {IS_DUE}
                ORDER BY next_attempt_at, rowid LIMIT 1) RETURNING *"
        );
        let row = sqlx::query_as::<_, JobRow>(&claim)
            .bind(Uuid::new_v4().to_string())
            .bind(LEASE_SECONDS)
            .fetch_optional(&mut *transaction)
            .await?;
        let lease = match row {
            Some(row) => Some(row.into_lease(catalog_id(&mut transaction).await?)?),
            None => None,
        };
        transaction.commit().await?;
        Ok(lease)
    }

    async fn finish(&self, lease: &PluginJobLease, finish: PluginJobFinish) -> AppResult<bool> {
        let mut transaction = self.0.begin_with("BEGIN IMMEDIATE").await?;
        let row = sqlx::query_as::<_, JobRow>(
            "SELECT * FROM plugin_worker_jobs WHERE id = ? AND lease_id = ? AND state = 'pending'
                AND lease_expires_at > unixepoch()",
        )
        .bind(&lease.job_id)
        .bind(&lease.lease_id)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(row) = row else { return Ok(false) };
        let attempts = row.attempts;
        let stored = row.into_lease(catalog_id(&mut transaction).await?)?;
        if stored.work != lease.work {
            return Ok(false);
        }
        let finish = if current_image(&mut transaction, &stored.work).await? {
            finish
        } else {
            PluginJobFinish::Obsolete
        };
        let (state, retry_delay, refund, issue) = match finish {
            PluginJobFinish::Succeeded(result) => {
                write_worker_result(&mut transaction, &stored.work, result).await?;
                ("succeeded", 0, 0, None)
            }
            PluginJobFinish::Obsolete => ("obsolete", 0, 0, None),
            PluginJobFinish::Interrupted => ("pending", 0, 1, None),
            PluginJobFinish::Retry(issue) if attempts < 3 => {
                ("pending", 2 * attempts, 0, Some(issue.code()))
            }
            PluginJobFinish::Failed(issue) | PluginJobFinish::Retry(issue) => {
                ("failed", 0, 0, Some(issue.code()))
            }
        };
        // Fence again after writing the result. Rolling back here also undoes that result.
        let transition = sqlx::query(
            "UPDATE plugin_worker_jobs SET state = ?, lease_id = NULL, lease_expires_at = NULL,
                next_attempt_at = unixepoch() + ?, attempts = attempts - ?, last_issue = ?,
                issue_at_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
             WHERE id = ? AND lease_id = ? AND lease_expires_at > unixepoch()",
        )
        .bind(state)
        .bind(retry_delay)
        .bind(refund)
        .bind(issue)
        .bind(&lease.job_id)
        .bind(&lease.lease_id)
        .execute(&mut *transaction)
        .await?;
        if transition.rows_affected() != 1 {
            return Ok(false);
        }
        transaction.commit().await?;
        Ok(true)
    }
}

async fn current_image(
    connection: &mut SqliteConnection,
    work: &PluginPreviewJob,
) -> AppResult<bool> {
    Ok(
        plugin_derived_data::preview_artifact(connection, &work.asset_id)
            .await?
            .is_some_and(|artifact| {
                artifact.source.revision == work.source_revision
                    && artifact.family.eq_ignore_ascii_case("IMAGE")
            }),
    )
}

async fn write_worker_result(
    connection: &mut SqliteConnection,
    work: &PluginPreviewJob,
    result: PluginWorkerResult,
) -> AppResult<()> {
    let (result_id, schema_version, value) = match result {
        PluginWorkerResult::PreviewSignature => (
            "preview-check",
            1,
            Map::from_iter([("signature".into(), json!("RIFFWEBP"))]),
        ),
        PluginWorkerResult::ImageHistogram {
            width,
            height,
            channels,
        } => {
            let [red, green, blue] = &*channels;
            (
                IMAGE_HISTOGRAM_RESULT_ID,
                IMAGE_HISTOGRAM_SCHEMA_VERSION,
                Map::from_iter([
                    ("width".into(), json!(width)),
                    ("height".into(), json!(height)),
                    ("red".into(), json!(red.as_slice())),
                    ("green".into(), json!(green.as_slice())),
                    ("blue".into(), json!(blue.as_slice())),
                ]),
            )
        }
    };
    let key = PluginDerivedResultKey {
        asset_id: work.asset_id.clone(),
        plugin_id: work.approval.plugin_id.clone(),
        publisher_fingerprint: work.approval.publisher_fingerprint,
        result_id: result_id.into(),
        package_digest: work.approval.package_digest,
        schema_version,
    };
    let encoded = plugin_derived_data::encode_result(&key, &value)?;
    if !plugin_derived_data::write_result(connection, &key, work.source_revision, encoded).await? {
        return Err(AppError::Internal(
            "Plugin source changed within a transaction".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
