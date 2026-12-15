-- Browser drafts only retain opaque file ids, never the document or a token.
CREATE TABLE IF NOT EXISTS input_files (
    id TEXT PRIMARY KEY, owner TEXT NOT NULL, job TEXT REFERENCES jobs(id) ON DELETE CASCADE,
    name TEXT NOT NULL, mime TEXT NOT NULL, digest TEXT NOT NULL, data BLOB NOT NULL,
    created INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS input_files_bound ON input_files(job,owner);
CREATE INDEX IF NOT EXISTS input_files_expiry ON input_files(created) WHERE job IS NULL;
CREATE TABLE IF NOT EXISTS input_apps (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE, apps TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS input_settings (
    owner TEXT PRIMARY KEY, prompts TEXT NOT NULL DEFAULT '[]', voice TEXT NOT NULL DEFAULT '{}'
);
