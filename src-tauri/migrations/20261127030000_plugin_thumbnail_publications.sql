-- One pending observation per asset. A newer thumbnail supersedes its predecessor.
CREATE TABLE plugin_thumbnail_publications (
    asset_id TEXT PRIMARY KEY NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    file_name TEXT NOT NULL,
    published_at_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX plugin_thumbnail_publications_order
    ON plugin_thumbnail_publications (published_at_ms, asset_id);

CREATE TABLE plugin_thumbnail_purge_cutoffs (
    plugin_id TEXT NOT NULL,
    publisher_fingerprint TEXT NOT NULL,
    purged_at_ms INTEGER NOT NULL,
    PRIMARY KEY (plugin_id, publisher_fingerprint)
) STRICT;
