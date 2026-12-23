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

CREATE TRIGGER IF NOT EXISTS clear_diagnostic_text AFTER UPDATE OF cleared ON diagnostic_runs
WHEN NEW.cleared=1 AND OLD.cleared=0
BEGIN
    DELETE FROM diagnostic_fragments WHERE call IN (SELECT seq FROM diagnostic_calls WHERE job=NEW.job);
END;
CREATE TABLE IF NOT EXISTS diagnostic_policy (
    owner TEXT PRIMARY KEY, auto INTEGER NOT NULL DEFAULT 0, tokenize INTEGER NOT NULL DEFAULT 0,
    kib INTEGER NOT NULL DEFAULT 8 CHECK(kib BETWEEN 1 AND 8)
);
CREATE INDEX IF NOT EXISTS diagnostic_due ON diagnostic_runs(finished) WHERE cleared=0;
CREATE TABLE IF NOT EXISTS diagnostic_transfer (
    call INTEGER PRIMARY KEY REFERENCES diagnostic_calls(seq) ON DELETE CASCADE,
    source TEXT, original INTEGER, bridge INTEGER, model INTEGER,
    deduplicated INTEGER, response_clipped INTEGER
);
CREATE TABLE IF NOT EXISTS diagnostic_local (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
    input INTEGER, output INTEGER
);

-- Include pre-upgrade messages without rewriting the old database. Never
-- count a final answer twice (result.text normally repeats messages).
DROP VIEW IF EXISTS diagnostic_turns;
CREATE VIEW diagnostic_turns AS
WITH base AS (
SELECT j.id, j.seq, j.chat, j.snapshot, j.state,
    COALESCE(j.binding->>'$.provider.appId',j.snapshot->>'$.ref.provider.appId') AS provider,
    j.selection->>'$.model' AS model,
    CASE WHEN json_type(j.snapshot,'$.result.usage')='object' THEN j.snapshot->'$.result.usage'
         WHEN json_type(j.snapshot,'$.modelUsage')='object' THEN j.snapshot->'$.modelUsage' END AS counters,
    l.input AS local_input, l.output AS local_output,
    length(CAST(j.text AS BLOB)) AS prompt_bytes,
    COALESCE(length(CAST(NULLIF(json_extract(j.snapshot, '$.result.text'),'') AS BLOB)),
        (SELECT SUM(length(CAST(json_extract(m.value,'$.text') AS BLOB)))
         FROM json_each(j.snapshot, '$.messages') m
         WHERE m.type='object' AND json_extract(m.value,'$.role')='assistant'), 0) AS reply_bytes
FROM jobs j LEFT JOIN diagnostic_local l ON l.job=j.id
WHERE j.state <> 'queued' AND j.snapshot IS NOT NULL
), measured AS (
SELECT *,
    CASE WHEN json_type(counters,'$.inputTokens')='integer'
        AND counters->>'inputTokens' BETWEEN 0 AND 9007199254740991 THEN counters->>'inputTokens' END AS input_tokens,
    CASE WHEN json_type(counters,'$.outputTokens')='integer'
        AND counters->>'outputTokens' BETWEEN 0 AND 9007199254740991 THEN counters->>'outputTokens' END AS output_tokens,
    CASE WHEN json_type(counters,'$.totalTokens')='integer'
        AND counters->>'totalTokens' BETWEEN 0 AND 9007199254740991 THEN counters->>'totalTokens' END AS total_tokens
FROM base
)
SELECT *,
    CASE WHEN input_tokens IS NULL AND output_tokens IS NULL AND total_tokens IS NULL
        THEN COALESCE(local_input,(prompt_bytes+3)/4) ELSE input_tokens END AS model_input,
    CASE WHEN input_tokens IS NULL AND output_tokens IS NULL AND total_tokens IS NULL
        THEN COALESCE(local_output,(reply_bytes+3)/4) ELSE output_tokens END AS model_output,
    counters->>'estimated' IS 1 OR COALESCE(counters->>'source' IN ('estimated','tokenizer'),0)
    OR (input_tokens IS NULL AND output_tokens IS NULL AND total_tokens IS NULL) AS estimated_usage,
    counters->>'partial' IS 1 OR state NOT IN ('succeeded','failed','cancelled')
    OR (total_tokens IS NULL AND (input_tokens IS NULL) <> (output_tokens IS NULL)) AS partial_usage
FROM measured;
