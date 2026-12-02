//! Catalog aggregation for authorized worker diagnostics.

use crate::core::{
    plugins::jobs::{PluginWorkerActivity, PluginWorkerActivityScope},
    AppError, AppResult,
};
use sqlx::{Row, SqlitePool};

pub(super) async fn summarize(
    pool: &SqlitePool,
    scopes: &[PluginWorkerActivityScope],
) -> AppResult<Vec<PluginWorkerActivity>> {
    if scopes.is_empty() {
        return Ok(Vec::new());
    }
    let scopes = serde_json::to_string(scopes)
        .map_err(|_| AppError::Internal("Could not encode worker activity scopes".into()))?;
    let rows = sqlx::query(
        "WITH authorized_jobs AS (
            SELECT job.plugin_id, job.worker_id, job.state, job.last_issue,
                coalesce(job.lease_expires_at > unixepoch(), 0) AS leased,
                job.next_attempt_at > unixepoch() AS deferred,
                row_number() OVER (PARTITION BY job.plugin_id, job.worker_id
                    ORDER BY job.last_issue IS NOT NULL DESC, job.issue_at_ms DESC, job.rowid DESC) AS issue_rank
            FROM json_each(?) AS scope
            JOIN plugin_worker_jobs AS job
                ON job.plugin_id = json_extract(scope.value, '$.plugin_id')
                AND job.activation_epoch = json_extract(scope.value, '$.activation_epoch')
                AND lower(hex(job.package_digest)) = json_extract(scope.value, '$.package_digest')
                AND lower(hex(job.publisher_fingerprint)) = json_extract(scope.value, '$.publisher_fingerprint')
                AND (job.background = 0 OR json_extract(scope.value, '$.background') = 1)
        )
        SELECT plugin_id, worker_id,
            sum(state = 'pending' AND leased = 0 AND deferred = 0) AS queued,
            sum(state = 'pending' AND leased = 1) AS running,
            sum(state = 'pending' AND leased = 0 AND deferred = 1) AS retrying,
            sum(state = 'succeeded') AS completed,
            sum(state = 'failed') AS failed,
            sum(state = 'obsolete') AS obsolete,
            max(CASE WHEN issue_rank = 1 THEN last_issue END) AS last_issue
        FROM authorized_jobs GROUP BY plugin_id, worker_id ORDER BY plugin_id, worker_id",
    ).bind(scopes).fetch_all(pool).await?;
    rows.into_iter()
        .map(|row| {
            Ok(PluginWorkerActivity {
                plugin_id: row.try_get("plugin_id")?,
                worker_id: row.try_get("worker_id")?,
                queued: row.try_get("queued")?,
                running: row.try_get("running")?,
                retrying: row.try_get("retrying")?,
                completed: row.try_get("completed")?,
                failed: row.try_get("failed")?,
                obsolete: row.try_get("obsolete")?,
                last_issue: row.try_get("last_issue")?,
            })
        })
        .collect()
}
