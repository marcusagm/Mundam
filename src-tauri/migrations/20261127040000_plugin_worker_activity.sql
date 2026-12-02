ALTER TABLE plugin_worker_jobs ADD COLUMN last_issue TEXT CHECK (last_issue IN (
    'timed_out', 'resource_limit', 'invalid_worker', 'preview_rejected',
    'guest_failure', 'host_failure', 'lease_expired'
));
ALTER TABLE plugin_worker_jobs ADD COLUMN issue_at_ms INTEGER NOT NULL DEFAULT 0;

CREATE INDEX plugin_worker_jobs_activity ON plugin_worker_jobs
    (plugin_id, activation_epoch, worker_id);
