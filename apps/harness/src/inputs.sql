-- Browser drafts only retain opaque file ids, never the document or a token.
CREATE TABLE IF NOT EXISTS input_files (
    id TEXT PRIMARY KEY, owner TEXT NOT NULL, job TEXT REFERENCES jobs(id) ON DELETE CASCADE,
    name TEXT NOT NULL, mime TEXT NOT NULL, digest TEXT NOT NULL, data BLOB NOT NULL,
    created INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS input_files_bound ON input_files(job,owner);
CREATE INDEX IF NOT EXISTS input_files_expiry ON input_files(created) WHERE job IS NULL;
-- Keep each attempt's immutable journal, but share the original upload bytes.
-- The source is always the first attempt, even after several failed starts.
CREATE TABLE IF NOT EXISTS message_retries (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
    source TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE
);
CREATE VIEW IF NOT EXISTS message_files AS
SELECT j.id AS job, f.id, f.owner, f.name, f.mime, f.digest, f.data, f.rowid AS position
FROM jobs j LEFT JOIN message_retries r ON r.job=j.id
JOIN input_files f ON f.job=coalesce(r.source,j.id);
CREATE TABLE IF NOT EXISTS input_apps (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE, apps TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS input_settings (
    owner TEXT PRIMARY KEY, prompts TEXT NOT NULL DEFAULT '[]', voice TEXT NOT NULL DEFAULT '{}'
);
