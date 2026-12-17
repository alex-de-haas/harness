-- Track source revisions only. No prompts, diagnostic payloads or attachment
-- data are copied into an external index. Owner checks stay on the live rows.
CREATE TABLE IF NOT EXISTS history_clock (
    id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL
);
INSERT OR IGNORE INTO history_clock VALUES (1,1);
CREATE TABLE IF NOT EXISTS history_jobs (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON UPDATE CASCADE ON DELETE CASCADE,
    revision INTEGER NOT NULL, created TEXT NOT NULL, updated TEXT NOT NULL,
    observed TEXT
);
CREATE TABLE IF NOT EXISTS history_chats (
    chat TEXT PRIMARY KEY REFERENCES chats(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL, created TEXT NOT NULL, updated TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS history_search_time ON history_jobs(updated DESC,job);
CREATE INDEX IF NOT EXISTS live_inputs_by_source ON live_inputs(source);
-- Existing transcripts may only have a chat-level clock. Never date a past
-- exchange with the time this migration happened to run.
INSERT OR IGNORE INTO history_jobs(job,revision,created,updated)
SELECT j.id,1,
    coalesce(strftime('%Y-%m-%dT%H:%M:%fZ', j.snapshot->>'firstObservedAt'),
             strftime('%Y-%m-%dT%H:%M:%fZ', j.snapshot->>'observedAt'),
             strftime('%Y-%m-%dT%H:%M:%fZ', c.updated),'1970-01-01T00:00:00.000Z'),
    coalesce(strftime('%Y-%m-%dT%H:%M:%fZ', j.snapshot->>'observedAt'),
             strftime('%Y-%m-%dT%H:%M:%fZ', c.updated),'1970-01-01T00:00:00.000Z')
FROM jobs j JOIN chats c ON c.id=j.chat
WHERE NOT EXISTS (SELECT 1 FROM history_jobs WHERE job=j.id);
INSERT OR IGNORE INTO history_chats(chat,revision,created,updated)
SELECT c.id,1,coalesce((SELECT MIN(h.created) FROM jobs j JOIN history_jobs h ON h.job=j.id WHERE j.chat=c.id),
                       strftime('%Y-%m-%dT%H:%M:%fZ',c.updated),'1970-01-01T00:00:00.000Z'),
       coalesce(strftime('%Y-%m-%dT%H:%M:%fZ',c.updated),'1970-01-01T00:00:00.000Z')
FROM chats c WHERE NOT EXISTS (SELECT 1 FROM history_chats WHERE chat=c.id);

CREATE TRIGGER IF NOT EXISTS history_chat_insert AFTER INSERT ON chats
BEGIN
    UPDATE history_clock SET revision=revision+1;
    INSERT INTO history_chats SELECT NEW.id,revision,
      strftime('%Y-%m-%dT%H:%M:%fZ','now'),strftime('%Y-%m-%dT%H:%M:%fZ','now') FROM history_clock;
END;
CREATE TRIGGER IF NOT EXISTS history_chat_update AFTER UPDATE OF owner,title ON chats
WHEN OLD.owner IS NOT NEW.owner OR OLD.title IS NOT NEW.title
BEGIN
    UPDATE history_clock SET revision=revision+1;
    UPDATE history_chats SET revision=(SELECT revision FROM history_clock),
      updated=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE chat=NEW.id;
END;

CREATE TRIGGER IF NOT EXISTS history_job_insert AFTER INSERT ON jobs
BEGIN
    UPDATE history_clock SET revision=revision+1;
    INSERT INTO history_jobs(job,revision,created,updated) SELECT NEW.id,revision,
      strftime('%Y-%m-%dT%H:%M:%fZ','now'),strftime('%Y-%m-%dT%H:%M:%fZ','now') FROM history_clock;
    UPDATE history_chats SET revision=(SELECT revision FROM history_clock),
      updated=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE chat=NEW.chat;
END;
CREATE TRIGGER IF NOT EXISTS history_job_update AFTER UPDATE OF id,text,state,session_id,snapshot,command,pending,binding ON jobs
WHEN OLD.id IS NOT NEW.id OR OLD.text IS NOT NEW.text OR OLD.state IS NOT NEW.state
  OR OLD.pending IS NOT NEW.pending OR OLD.binding IS NOT NEW.binding
  OR OLD.session_id IS NOT NEW.session_id OR OLD.snapshot IS NOT NEW.snapshot OR OLD.command IS NOT NEW.command
BEGIN
    UPDATE history_clock SET revision=revision+1;
    UPDATE history_jobs SET revision=(SELECT revision FROM history_clock),
      updated=strftime('%Y-%m-%dT%H:%M:%fZ','now')
      WHERE job=NEW.id OR job=(SELECT source FROM live_inputs WHERE job=NEW.id);
    UPDATE history_chats SET revision=(SELECT revision FROM history_clock),
      updated=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE chat=NEW.chat;
END;
CREATE TRIGGER IF NOT EXISTS history_job_delete AFTER DELETE ON jobs
BEGIN
    UPDATE history_clock SET revision=revision+1;
    UPDATE history_chats SET revision=(SELECT revision FROM history_clock),
      updated=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE chat=OLD.chat;
END;

-- Output bytes are immutable and may arrive after the turn has completed.
CREATE TRIGGER IF NOT EXISTS history_output_ready AFTER UPDATE OF state ON outputs
WHEN OLD.state <> 'ready' AND NEW.state='ready'
BEGIN
    UPDATE history_clock SET revision=revision+1;
    UPDATE history_jobs SET revision=(SELECT revision FROM history_clock),
      updated=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE job=NEW.job;
    UPDATE history_chats SET revision=(SELECT revision FROM history_clock),
      updated=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE chat=(SELECT chat FROM jobs WHERE id=NEW.job);
END;

-- Parked runs can change their visible state without a new provider snapshot.
-- Invalidate run and history cursors in the same transaction as the inbox.
CREATE VIEW IF NOT EXISTS history_question_refresh AS SELECT id FROM jobs WHERE 0;
CREATE TRIGGER IF NOT EXISTS history_question_refresh_job
INSTEAD OF INSERT ON history_question_refresh
BEGIN
    UPDATE history_clock SET revision=revision+1;
    UPDATE history_jobs SET revision=(SELECT revision FROM history_clock),
      updated=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE job=NEW.id;
    UPDATE history_chats SET revision=(SELECT revision FROM history_clock),
      updated=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE chat=(SELECT chat FROM jobs WHERE id=NEW.id);
END;
CREATE TRIGGER IF NOT EXISTS history_dismiss AFTER INSERT ON dismissed_questions
BEGIN
    INSERT INTO history_question_refresh VALUES (NEW.source);
END;
CREATE TRIGGER IF NOT EXISTS history_reply_queue AFTER INSERT ON decision_replies
BEGIN
    INSERT INTO history_question_refresh VALUES (NEW.source);
END;
CREATE TRIGGER IF NOT EXISTS history_reply_cancel AFTER DELETE ON decision_replies
BEGIN
    INSERT INTO history_question_refresh VALUES (OLD.source);
END;
CREATE TRIGGER IF NOT EXISTS history_binding AFTER UPDATE OF session_id,binding ON chats
WHEN OLD.session_id IS NOT NEW.session_id OR OLD.binding IS NOT NEW.binding
BEGIN
    INSERT INTO history_question_refresh
      SELECT id FROM jobs WHERE chat=NEW.id AND state='succeeded' AND pending>0;
END;
