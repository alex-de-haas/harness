CREATE TABLE IF NOT EXISTS settings (
    owner TEXT PRIMARY KEY, max_runs INTEGER NOT NULL DEFAULT 4, instructions TEXT NOT NULL DEFAULT ''
);
-- Account identity includes the native installation, implementation and connection revision.
-- A fresh grant revision prevents queued work surviving a revoke/re-enable cycle.
CREATE TABLE IF NOT EXISTS external_connection_access (
    owner TEXT NOT NULL, connection_id TEXT NOT NULL, revision TEXT NOT NULL,
    PRIMARY KEY(owner, connection_id)
);
CREATE TABLE IF NOT EXISTS profiles (
    id TEXT PRIMARY KEY, owner TEXT NOT NULL, data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS profile_owner ON profiles(owner);
-- The chat workflow uses one revision for all of the owner's profiles, including
-- private ones. UI saves and deletions must invalidate outstanding workflow writes.
CREATE TABLE IF NOT EXISTS profile_directories (
    owner TEXT PRIMARY KEY, revision INTEGER NOT NULL
);
CREATE TRIGGER IF NOT EXISTS profile_added AFTER INSERT ON profiles BEGIN
    INSERT INTO profile_directories VALUES(NEW.owner,1)
    ON CONFLICT(owner) DO UPDATE SET revision=revision+1;
END;
CREATE TRIGGER IF NOT EXISTS profile_changed AFTER UPDATE OF data ON profiles BEGIN
    INSERT INTO profile_directories VALUES(NEW.owner,1)
    ON CONFLICT(owner) DO UPDATE SET revision=revision+1;
END;
CREATE TRIGGER IF NOT EXISTS profile_removed AFTER DELETE ON profiles BEGIN
    INSERT INTO profile_directories VALUES(OLD.owner,1)
    ON CONFLICT(owner) DO UPDATE SET revision=revision+1;
END;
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
CREATE INDEX IF NOT EXISTS job_queue ON jobs(chat, seq)
  WHERE state IN ('starting','running','stopping','queued');
CREATE UNIQUE INDEX IF NOT EXISTS one_active ON jobs(chat)
  WHERE state IN ('starting','running','stopping');
-- Only the first plain follow-up sent during this run can wait for live
-- input. Until then it is an ordinary, cancellable queue entry.
CREATE TABLE IF NOT EXISTS pending_live_inputs (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
    source TEXT UNIQUE NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    generation TEXT
);
CREATE TRIGGER IF NOT EXISTS end_pending_live_input AFTER UPDATE OF state ON jobs
WHEN OLD.state IN ('starting','running') AND NEW.state NOT IN ('starting','running')
BEGIN
    DELETE FROM pending_live_inputs WHERE source=NEW.id;
END;
-- Reserve the input's place before a provider call. A row is a control,
-- never a runnable turn, unless an explicit rejection removes the row.
CREATE TABLE IF NOT EXISTS live_inputs (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
    source TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    generation TEXT NOT NULL, revision TEXT NOT NULL, anchor TEXT NOT NULL
);
-- Queue replies locally. Only the head of the queue may reserve a native
-- continuation, since starting any other turn supersedes that reservation.
CREATE TABLE IF NOT EXISTS decision_replies (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON UPDATE CASCADE ON DELETE CASCADE,
    source TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    decision TEXT NOT NULL, revision TEXT NOT NULL, generation TEXT NOT NULL,
    request TEXT UNIQUE NOT NULL, response TEXT NOT NULL, control TEXT,
    reserved INTEGER NOT NULL DEFAULT 0,
    UNIQUE(source,generation,decision,revision)
);
-- Local presentation state only. The provider may repeat the question in
-- later snapshots, or publish a revised question with the same id.
CREATE TABLE IF NOT EXISTS dismissed_questions (
    source TEXT NOT NULL REFERENCES jobs(id) ON UPDATE CASCADE ON DELETE CASCADE,
    generation TEXT NOT NULL, decision TEXT NOT NULL, revision TEXT NOT NULL,
    PRIMARY KEY (source,generation,decision,revision)
);
-- Older builds zeroed the count on completion, even for unanswered questions.
UPDATE jobs SET pending=(SELECT count(*) FROM json_each(snapshot,'$.pending') q
    WHERE q.value->>'delivery'='next_turn')
WHERE state='succeeded' AND pending=0 AND snapshot IS NOT NULL AND
    EXISTS(SELECT 1 FROM json_each(snapshot,'$.pending') q WHERE q.value->>'delivery'='next_turn');
-- One source of truth for the badge, chat and inbox. An interrupted run
-- exposes one recovery action in place of its potentially stale questions.
DROP VIEW IF EXISTS open_decisions;
CREATE VIEW open_decisions AS
WITH candidates AS (
    SELECT j.id,j.chat,j.seq,j.snapshot,j.state,
        (j.snapshot->>'state' IS 'unknown' OR j.snapshot->>'phase' IS 'interrupted'
        OR coalesce(j.snapshot->>'freshness','') IN ('last_known','unavailable')) AS interrupted
    FROM jobs j JOIN chats c ON c.id=j.chat
    WHERE j.pending>0 AND (j.state='running' OR
        (j.state='succeeded' AND j.session_id=c.session_id AND j.binding=c.binding))
)
SELECT j.id,j.chat,j.seq,j.interrupted,j.snapshot->>'generation' AS generation,q.value AS item
FROM candidates j LEFT JOIN json_each(j.snapshot,'$.pending') q ON NOT j.interrupted
WHERE (j.interrupted AND j.state='running') OR
    (q.type='object' AND (j.state='running' OR q.value->>'delivery'='next_turn') AND NOT EXISTS (
        SELECT 1 FROM decision_replies a WHERE a.source=j.id AND a.generation=j.snapshot->>'generation'
          AND a.decision=q.value->>'id' AND a.revision=q.value->>'revision'
    ) AND NOT EXISTS (
        SELECT 1 FROM dismissed_questions h WHERE h.source=j.id AND h.generation=j.snapshot->>'generation'
          AND h.decision=q.value->>'id' AND h.revision=q.value->>'revision'
          AND q.value->>'kind'='question' AND (q.value->>'delivery'='next_turn'
            OR (q.value->>'delivery'='continue_run' AND json_type(q.value,'$.isBlocking')='false'))
    ));
CREATE TABLE IF NOT EXISTS requests (
    owner TEXT NOT NULL, request_id TEXT NOT NULL, fingerprint TEXT NOT NULL, chat TEXT NOT NULL,
    PRIMARY KEY (owner, request_id)
);
-- The file has an opaque local name unrelated to provider input. Its job
-- captures the exact provider installation even after a chat changes model.
CREATE TABLE IF NOT EXISTS outputs (
    job TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    id TEXT NOT NULL, storage_key TEXT UNIQUE NOT NULL, kind TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('generating','saving','ready','failed','cancelled','expired')),
    name TEXT NOT NULL, mime TEXT NOT NULL, size INTEGER NOT NULL, digest TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0, retry_at INTEGER,
    PRIMARY KEY (job,id)
);
CREATE INDEX IF NOT EXISTS outputs_due ON outputs(retry_at) WHERE retry_at IS NOT NULL;
-- Deletion is durable even if the process exits between a chat deletion
-- and the unlink, or a download is in flight while the chat is deleted.
CREATE TABLE IF NOT EXISTS output_cleanup (storage_key TEXT PRIMARY KEY);
CREATE TRIGGER IF NOT EXISTS release_output AFTER DELETE ON outputs
BEGIN
    INSERT OR IGNORE INTO output_cleanup VALUES(OLD.storage_key);
END;
