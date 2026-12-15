-- The provider may drop tools from the tail snapshot. A call survives that
-- rotation, but never outlives its owning job. Payloads stay off the chat path.
CREATE TABLE IF NOT EXISTS diagnostic_calls (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    job TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    tool TEXT NOT NULL, agent TEXT NOT NULL,
    name TEXT NOT NULL, state TEXT NOT NULL,
    duration INTEGER, exit_code INTEGER, signature TEXT,
    arguments TEXT, output TEXT, truncated INTEGER NOT NULL,
    summary INTEGER NOT NULL, descriptor_tokens INTEGER,
    UNIQUE (job, agent, tool)
);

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
