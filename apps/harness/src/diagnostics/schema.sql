-- The provider may drop tools from the tail snapshot. A call survives that
-- rotation, but never outlives its owning job. Payloads stay off the chat path.
CREATE TABLE IF NOT EXISTS diagnostic_calls (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    job TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    tool TEXT NOT NULL, agent TEXT NOT NULL,
    name TEXT NOT NULL, state TEXT NOT NULL,
    duration INTEGER, exit_code INTEGER, signature TEXT,
    descriptor_tokens INTEGER,
    UNIQUE (job, agent, tool)
);

-- A small, durable record per side of a tool call. NULL original sizes
-- distinguish legacy fragments and summaries from genuine empty results.
CREATE TABLE IF NOT EXISTS diagnostic_parts (
    call INTEGER NOT NULL REFERENCES diagnostic_calls(seq) ON DELETE CASCADE,
    side TEXT NOT NULL CHECK(side IN ('input','output')),
    bytes INTEGER, tokens INTEGER, token_source TEXT, digest TEXT,
    stored INTEGER NOT NULL, head_bytes INTEGER,
    clipped INTEGER NOT NULL, summary INTEGER NOT NULL, terminal INTEGER NOT NULL,
    PRIMARY KEY (call,side)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS diagnostic_fragments (
    call INTEGER NOT NULL, side TEXT NOT NULL, body TEXT NOT NULL,
    PRIMARY KEY (call,side),
    FOREIGN KEY (call,side) REFERENCES diagnostic_parts(call,side) ON DELETE CASCADE
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS diagnostic_settings (
    owner TEXT PRIMARY KEY, days INTEGER NOT NULL CHECK(days BETWEEN 1 AND 3650)
);
-- The retention clock starts at local completion, even for long-lived runs.
-- A cleared run stays cleared if a provider replays an earlier event.
CREATE TABLE IF NOT EXISTS diagnostic_runs (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
    finished INTEGER, cleared INTEGER NOT NULL DEFAULT 0
);
CREATE TRIGGER IF NOT EXISTS diagnostic_finished AFTER UPDATE OF state ON jobs
WHEN NEW.state IN ('succeeded','cancelled','failed') AND OLD.state <> NEW.state
BEGIN
    UPDATE diagnostic_runs SET finished=unixepoch() WHERE job=NEW.id;
END;

CREATE VIEW IF NOT EXISTS diagnostic_inventory AS
SELECT c.owner,r.job,CASE WHEN j.state IN ('succeeded','cancelled','failed') THEN r.finished END AS finished,
       d.seq AS call,SUM(p.stored) AS bytes
FROM diagnostic_runs r JOIN jobs j ON j.id=r.job JOIN chats c ON c.id=j.chat
JOIN diagnostic_calls d ON d.job=r.job JOIN diagnostic_parts p ON p.call=d.seq
WHERE NOT r.cleared GROUP BY d.seq;

-- Include pre-upgrade messages without rewriting the old database. Never
-- count a final answer twice (result.text normally repeats messages).
CREATE VIEW IF NOT EXISTS diagnostic_turns AS
SELECT j.id, j.seq, j.chat, j.snapshot, j.state,
    json_extract(j.snapshot, '$.result.usage.inputTokens') AS input_tokens,
    json_extract(j.snapshot, '$.result.usage.outputTokens') AS output_tokens,
    json_extract(j.snapshot, '$.result.usage.estimated') IS 1 AS estimated_usage,
    length(CAST(j.text AS BLOB)) AS prompt_bytes,
    COALESCE(length(CAST(NULLIF(json_extract(j.snapshot, '$.result.text'),'') AS BLOB)),
        (SELECT SUM(length(CAST(json_extract(m.value,'$.text') AS BLOB)))
         FROM json_each(j.snapshot, '$.messages') m
         WHERE m.type='object' AND json_extract(m.value,'$.role')='assistant'), 0) AS reply_bytes
FROM jobs j WHERE j.state <> 'queued' AND j.snapshot IS NOT NULL;
