-- Reserve an ID without making a conversation visible to the user or agent.
-- On publication, only the draft keeps the payload. SET NULL retains a replay
-- tombstone after a user deletes the chat.
CREATE TABLE IF NOT EXISTS assistant_handoffs (
    id TEXT PRIMARY KEY,
    owner TEXT NOT NULL,
    caller TEXT NOT NULL,
    installation TEXT NOT NULL,
    request_id TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('pending','finalized','cancelled','expired')),
    prompt TEXT,
    app_ids TEXT,
    chat TEXT REFERENCES chats(id) ON DELETE SET NULL,
    UNIQUE(owner, caller, installation, request_id),
    CHECK((prompt IS NOT NULL) = (state = 'pending')),
    CHECK((app_ids IS NOT NULL) = (state = 'pending')),
    CHECK(chat IS NULL OR (state = 'finalized' AND chat = id))
);
CREATE INDEX IF NOT EXISTS assistant_pending ON assistant_handoffs(created_ms) WHERE state = 'pending';
CREATE INDEX IF NOT EXISTS assistant_replay ON assistant_handoffs(created_ms) WHERE chat IS NULL;
CREATE INDEX IF NOT EXISTS assistant_chat ON assistant_handoffs(chat) WHERE chat IS NOT NULL;

CREATE TABLE IF NOT EXISTS assistant_drafts (
    chat TEXT PRIMARY KEY REFERENCES chats(id) ON DELETE CASCADE,
    prompt TEXT NOT NULL,
    app_ids TEXT NOT NULL
);
