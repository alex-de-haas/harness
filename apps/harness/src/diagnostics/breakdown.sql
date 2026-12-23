-- Always return the full total, even on an empty page. Never attribute model usage
-- to individual tools. Rank those by known argument and result tokens instead.
, groups AS (
    SELECT bucket, CASE bucket WHEN 'chat' THEN chat WHEN 'turn' THEN id WHEN 'model' THEN json_array(provider,model) END AS key,
        CASE bucket WHEN 'turn' THEN chat END AS parent,
        COUNT(*) AS turns, SUM(estimated) AS estimates, SUM(partial) AS partial,
        SUM(input) AS input, SUM(output) AS output,SUM(total) AS tokens,
        SUM(CASE WHEN estimated THEN total ELSE 0 END) AS estimated_tokens,
        SUM(CASE WHEN NOT estimated THEN total END) AS reported_tokens,
        SUM(partial_usage) AS partial_usage,SUM(tokenized) AS tokenized,
        SUM(reasoning) AS reasoning,COUNT(reasoning) AS reasoning_turns,
        SUM(written) AS written,COUNT(written) AS write_turns,
        SUM(input_bytes) AS input_bytes,SUM(output_bytes) AS output_bytes,
        SUM(cached) AS cached, COUNT(cached) AS cache_turns,
        SUM(calls) AS calls, SUM(errors) AS errors, SUM(truncations) AS truncations,
        SUM(repeats) AS repeats, SUM(args) AS args, SUM(result) AS result,
        SUM(estimated_calls) AS estimated_calls, SUM(unknown_calls) AS unknown_calls
    FROM usage CROSS JOIN (SELECT 'total' AS bucket UNION ALL SELECT ?6 WHERE ?6<>'tool')
    GROUP BY bucket,key
    UNION ALL
    SELECT 'tool', name, NULL, NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,SUM(input_bytes),SUM(output_bytes),NULL,NULL,
        COUNT(*), SUM(failed), SUM(clipped), SUM(repeated), SUM(args), SUM(result),
        SUM(estimated), SUM(unknown)
    FROM calls WHERE ?6='tool' GROUP BY name
), page AS (
    SELECT * FROM groups WHERE bucket<>'total'
    ORDER BY COALESCE(tokens,COALESCE(args,0)+COALESCE(result,0)) DESC, calls DESC, key
    LIMIT ?7 OFFSET ?8
)
SELECT * FROM groups WHERE bucket='total'
UNION ALL SELECT * FROM page
