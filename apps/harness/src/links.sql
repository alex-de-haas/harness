-- Deleting an individual chat drops the edge only. The workspace still
-- owns every remaining chat independently.
CREATE TABLE IF NOT EXISTS chat_links (
    child TEXT PRIMARY KEY REFERENCES chats(id) ON DELETE CASCADE,
    parent TEXT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK(kind IN ('consult','delegate')),
    message TEXT,
    CHECK(child <> parent)
);
CREATE INDEX IF NOT EXISTS chat_children ON chat_links(parent);

-- A pin references an existing transcript entry. No private text or files
-- are copied, and pins never become implicit context for another run.
CREATE TABLE IF NOT EXISTS message_pins (
    job TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    message TEXT NOT NULL,
    PRIMARY KEY (job, message)
);
