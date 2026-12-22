-- The caller resolves the owner and the optional turn boundaries in this transaction.
WITH members AS (
    SELECT id, title, updated FROM chats WHERE owner=?1 AND id=?2
    UNION ALL
    SELECT c.id, c.title, c.updated FROM area_chats ac JOIN chats c ON c.id=ac.chat
    WHERE c.owner=?1 AND ac.area=?3
), turns AS (
    SELECT t.id, t.seq, t.chat, t.prompt_bytes, t.reply_bytes,
        t.input_tokens, t.output_tokens, t.estimated_usage,
        json_extract(t.snapshot,'$.result.usage.cachedInputTokens') AS cached,
        typeof(t.input_tokens)='integer' AND t.input_tokens>=0 AND
        typeof(t.output_tokens)='integer' AND t.output_tokens>=0 AS reported,
        json_extract(t.snapshot,'$.coverage.tools') IS 'truncated' OR
        json_extract(t.snapshot,'$.coverage.messages') IS 'truncated' AS partial,
        CASE WHEN NOT EXISTS (SELECT 1 FROM diagnostic_calls d WHERE d.job=t.id)
            THEN json_extract(t.snapshot,'$.tools') END AS legacy
    FROM members m JOIN diagnostic_turns t ON t.chat=m.id
    WHERE t.seq BETWEEN ?4 AND ?5
), calls AS (
    SELECT d.job, d.name, d.state='failed' AS failed,
        COALESCE(i.clipped,0) OR COALESCE(o.clipped,0) AS clipped,
        d.signature IS NOT NULL AND row_number() OVER (
            PARTITION BY t.chat,d.signature ORDER BY t.seq,d.seq
        )>1 AS repeated,
        COALESCE(i.tokens,(i.bytes+3)/4) AS args,
        COALESCE(o.tokens,(o.bytes+3)/4) AS result,
        i.token_source IS 'estimated' OR o.token_source IS 'estimated'
            OR (i.tokens IS NULL AND i.bytes IS NOT NULL)
            OR (o.tokens IS NULL AND o.bytes IS NOT NULL) AS estimated,
        (i.bytes IS NULL AND i.tokens IS NULL AND i.stored IS NOT NULL)
            OR (o.bytes IS NULL AND o.tokens IS NULL AND o.stored IS NOT NULL)
            OR (i.call IS NULL AND o.call IS NULL) AS unknown,
        COALESCE(i.tokens,(COALESCE(i.bytes,i.stored)+3)/4,0)
            + COALESCE(o.tokens,(COALESCE(o.bytes,o.stored)+3)/4,0) AS fallback
    FROM turns t JOIN diagnostic_calls d ON d.job=t.id
    LEFT JOIN diagnostic_parts i ON i.call=d.seq AND i.side='input'
    LEFT JOIN diagnostic_parts o ON o.call=d.seq AND o.side='output'
    UNION ALL
    SELECT t.id, COALESCE(json_extract(j.value,'$.name'),'unknown'),
        json_extract(j.value,'$.state') IS 'failed', 0,0,NULL,NULL,0,1,0
    FROM turns t, json_each(t.legacy) j WHERE j.type='object'
), per_job AS (
    SELECT job, COUNT(*) AS calls, SUM(failed) AS errors, SUM(clipped) AS truncations,
        SUM(repeated) AS repeats, SUM(args) AS args, SUM(result) AS result,
        SUM(estimated) AS estimated_calls, SUM(unknown) AS unknown_calls, SUM(fallback) AS fallback
    FROM calls GROUP BY job
), usage AS (
    SELECT t.chat, t.id, t.partial OR COALESCE(json_array_length(t.legacy),0)>0 AS partial,
        CASE WHEN t.reported THEN t.input_tokens
             ELSE (t.prompt_bytes+3)/4 + COALESCE(d.fallback,0) END AS input,
        CASE WHEN t.reported THEN t.output_tokens ELSE (t.reply_bytes+3)/4 END AS output,
        CASE WHEN t.reported AND typeof(t.cached)='integer' AND t.cached BETWEEN 0 AND t.input_tokens
             THEN t.cached END AS cached,
        t.estimated_usage OR NOT t.reported AS estimated,
        d.calls, d.errors, d.truncations, d.repeats, d.args, d.result, d.estimated_calls, d.unknown_calls
    FROM turns t LEFT JOIN per_job d ON d.job=t.id
)
