CREATE TABLE plugin_worker_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    asset_id TEXT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    plugin_id TEXT NOT NULL CHECK (length(plugin_id) BETWEEN 1 AND 128),
    worker_id TEXT NOT NULL CHECK (length(worker_id) BETWEEN 1 AND 32),
    publisher_fingerprint BLOB NOT NULL CHECK (length(publisher_fingerprint) = 32),
    package_digest BLOB NOT NULL CHECK (length(package_digest) = 32),
    activation_epoch TEXT NOT NULL CHECK (length(activation_epoch) BETWEEN 1 AND 128),
    source_revision BLOB NOT NULL CHECK (length(source_revision) = 32),
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'succeeded', 'obsolete', 'failed')),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 3),
    lease_id TEXT,
    lease_expires_at INTEGER,
    next_attempt_at INTEGER NOT NULL DEFAULT (unixepoch()),
    CHECK ((lease_id IS NULL) = (lease_expires_at IS NULL)),
    CHECK (state = 'pending' OR lease_id IS NULL),
    UNIQUE (asset_id, plugin_id, worker_id, publisher_fingerprint, package_digest, activation_epoch, source_revision)
) STRICT;

CREATE INDEX plugin_worker_jobs_ready ON plugin_worker_jobs (next_attempt_at, lease_expires_at)
    WHERE state = 'pending';
