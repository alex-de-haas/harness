-- Only the reviewed workflow ceiling is retained. The app and user tokens
-- used to authorize the dispatch never enter the database.
CREATE TABLE IF NOT EXISTS workflow_admissions (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
    workflow TEXT NOT NULL
);

-- Bind results to the originally assigned turn. Deleting a queued assignment
-- or starting a subsequent private conversation must not swap in a new result.
CREATE TABLE IF NOT EXISTS delegated_chats (
    child TEXT PRIMARY KEY REFERENCES chats(id) ON DELETE CASCADE,
    job TEXT UNIQUE REFERENCES jobs(id) ON DELETE SET NULL,
    parent_job TEXT NOT NULL,
    profile TEXT NOT NULL,
    revision INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS delegation_parent ON delegated_chats(parent_job);
