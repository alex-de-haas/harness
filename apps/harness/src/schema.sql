CREATE TABLE IF NOT EXISTS settings (
    owner TEXT PRIMARY KEY, max_runs INTEGER NOT NULL DEFAULT 4, instructions TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS profiles (
    id TEXT PRIMARY KEY, owner TEXT NOT NULL, data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS profile_owner ON profiles(owner);
CREATE TABLE IF NOT EXISTS chats (
    id TEXT PRIMARY KEY, owner TEXT NOT NULL, title TEXT NOT NULL,
    selection TEXT NOT NULL, session_id TEXT, binding TEXT,
    paused INTEGER NOT NULL DEFAULT 0, problem TEXT, updated TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS chat_list ON chats(owner, updated DESC);
-- Store the immutable target and the exact command before touching a provider.
-- No service token or user grant is ever stored here.
CREATE TABLE IF NOT EXISTS jobs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT UNIQUE NOT NULL,
    chat TEXT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    selection TEXT NOT NULL, text TEXT NOT NULL, context TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('queued','starting','running','stopping','succeeded','cancelled','failed')),
    reason TEXT NOT NULL, session_id TEXT, binding TEXT, session_body TEXT, command TEXT,
    stop_id TEXT, stop_body TEXT, retry_at INTEGER NOT NULL DEFAULT 0, snapshot TEXT, pending INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS history ON jobs(chat, seq);
CREATE UNIQUE INDEX IF NOT EXISTS one_active ON jobs(chat)
  WHERE state IN ('starting','running','stopping');
CREATE TABLE IF NOT EXISTS requests (
    owner TEXT NOT NULL, request_id TEXT NOT NULL, fingerprint TEXT NOT NULL, chat TEXT NOT NULL,
    PRIMARY KEY (owner, request_id)
);
