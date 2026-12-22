-- The area UUID is also the assistant's stable Core owner session. Individual
-- chats and provider sessions can disappear without orphaning the worktrees.
CREATE TABLE IF NOT EXISTS areas (
    id TEXT PRIMARY KEY, owner TEXT NOT NULL, title TEXT NOT NULL,
    pinned INTEGER NOT NULL DEFAULT 0, completed INTEGER NOT NULL DEFAULT 0,
    updated TEXT NOT NULL, core_id TEXT UNIQUE, preparing TEXT, incomplete TEXT, deletion TEXT
);
CREATE INDEX IF NOT EXISTS area_owner ON areas(owner,pinned,updated);
CREATE TABLE IF NOT EXISTS area_chats (
    chat TEXT PRIMARY KEY REFERENCES chats(id) ON DELETE CASCADE,
    area TEXT NOT NULL REFERENCES areas(id) ON DELETE RESTRICT
);
CREATE INDEX IF NOT EXISTS area_members ON area_chats(area);

-- An interrupted workflow request is retried at its original revision.
CREATE TABLE IF NOT EXISTS area_workflows (
    area TEXT PRIMARY KEY REFERENCES areas(id) ON DELETE CASCADE,
    request TEXT NOT NULL, revision INTEGER NOT NULL, action TEXT NOT NULL
);

-- A native provider may allocate worktrees through Core MCP during a run.
CREATE TABLE IF NOT EXISTS area_discovery (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
    attempts INTEGER NOT NULL DEFAULT 0, retry_at INTEGER NOT NULL DEFAULT 0
);
