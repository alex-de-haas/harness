//! Only documented measurements cross into reports. Never forward a provider's raw JSON.
use super::*;

const KEYS: &[&str] = &[
    "inputTokens",
    "outputTokens",
    "totalTokens",
    "cachedInputTokens",
    "cacheWriteInputTokens",
    "reasoningOutputTokens",
    "durationNs",
    "durationMs",
    "loadNs",
    "promptEvalNs",
    "evalNs",
    "timeToFirstTokenMs",
    "costUsd",
    "contextWindow",
    "webSearchRequests",
    "maxOutputTokens",
    "index",
];

fn metrics(raw: &Value) -> Value {
    let mut row = json!({});
    for &k in KEYS {
        if raw[k]
            .as_f64()
            .is_some_and(|n| (0.0..=9_007_199_254_740_991.0).contains(&n))
            && (raw[k].is_u64() || matches!(k, "costUsd" | "durationMs" | "timeToFirstTokenMs"))
        {
            row[k] = raw[k].clone();
        }
    }
    // Extensions are single observations. Aggregation requires an explicit rule
    // (for example a latency and a counter cannot both be summed).
    if let Some(extra) = raw["extra"].as_object() {
        for (key, m) in extra.iter().take(16) {
            if !key.is_empty()
                && key.len() <= 48
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                && matches!(
                    m["source"].as_str(),
                    Some("reported" | "estimated" | "tokenizer")
                )
                && matches!(
                    m["unit"].as_str(),
                    Some("tokens" | "ms" | "count" | "bytes" | "percent" | "USD")
                )
                && m["value"]
                    .as_f64()
                    .is_some_and(|v| (0.0..=9_007_199_254_740_991.0).contains(&v))
            {
                row["extra"][key] =
                    json!({"value":m["value"],"unit":m["unit"],"source":m["source"]});
            }
        }
    }
    if let Some(model) = raw["model"].as_str().filter(|s| s.len() <= 160) {
        row["model"] = json!(model);
    }
    if raw["partial"] == true {
        row["partial"] = json!(true);
    }
    if matches!(
        raw["source"].as_str(),
        Some("tokenizer" | "estimated" | "reported")
    ) {
        row["source"] = raw["source"].clone();
    }
    row
}

pub(super) fn fields(raw: Option<&str>) -> Value {
    let Some(value) = raw.and_then(|s| serde_json::from_str::<Value>(s).ok()) else {
        return Value::Null;
    };
    let mut row = metrics(&value);
    if let Some(models) = value["models"].as_array() {
        row["models"] = json!(models.iter().take(32).map(metrics).collect::<Vec<_>>());
    }
    row
}

pub(super) async fn requests(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param((chat, job)): Param<(String, String)>,
) -> Reply {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT j.snapshot->'$.modelRequests' FROM jobs j
        JOIN chats c ON j.chat=c.id WHERE c.owner=? AND c.id=? AND j.id=?",
    )
    .bind(actor.user)
    .bind(chat)
    .bind(job)
    .fetch_one(&app.db)
    .await?;
    let records = raw
        .and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok())
        .unwrap_or_default();
    Ok(Json(
        json!({"requests":records.iter().take(512).map(metrics).collect::<Vec<_>>()}),
    ))
}

// Group only compact counters. Per-model splits inside a provider receipt are a drilldown,
// never extra turns. The selection is frozen on the job, even if the chat later switches.
pub(super) async fn groups(
    db: &mut SqliteConnection,
    owner: &str,
    chat: Option<&str>,
    area: Option<&str>,
) -> Result<Vec<Value>> {
    let rows = sqlx::query("WITH scoped AS (
        SELECT t.provider,t.model,t.estimated_usage,t.partial_usage,
            COALESCE(t.total_tokens,t.model_input+t.model_output) AS total,
            CASE WHEN NOT t.estimated_usage THEN t.input_tokens END AS input,
            CASE WHEN NOT t.estimated_usage THEN t.output_tokens END AS output,
            CASE WHEN NOT t.estimated_usage THEN t.counters END AS reported
        FROM diagnostic_turns t JOIN chats c ON c.id=t.chat
        WHERE c.owner=?1 AND (t.chat=?2 OR t.chat IN (SELECT chat FROM area_chats WHERE area=?3))
    ), values_by_turn AS (
        SELECT *,CASE WHEN reported->>'cachedInputTokens' BETWEEN 0 AND input THEN reported->>'cachedInputTokens' END AS cached,
        CASE WHEN reported->>'cacheWriteInputTokens' BETWEEN 0 AND input THEN reported->>'cacheWriteInputTokens' END AS written,
        CASE WHEN reported->>'reasoningOutputTokens' BETWEEN 0 AND output THEN reported->>'reasoningOutputTokens' END AS reasoning,
        CASE WHEN reported->>'costUsd' BETWEEN 0 AND 1e12 THEN reported->>'costUsd' END AS cost,
        CASE WHEN COALESCE(reported->>'durationMs',(reported->>'durationNs')/1e6) BETWEEN 0 AND 1e12
            THEN COALESCE(reported->>'durationMs',(reported->>'durationNs')/1e6) END AS duration
        FROM scoped
    )
    SELECT provider,model,COUNT(*) AS turns,SUM(NOT estimated_usage) AS reported_turns,
        SUM(partial_usage) AS partial,SUM(CASE WHEN estimated_usage THEN total ELSE 0 END) AS estimates,
        json_object('inputTokens',SUM(input),'outputTokens',SUM(output),'totalTokens',SUM(total) FILTER(WHERE NOT estimated_usage),
            'cachedInputTokens',SUM(cached),'cacheWriteInputTokens',SUM(written),
            'reasoningOutputTokens',SUM(reasoning),'costUsd',SUM(cost),'durationMs',SUM(duration)) AS usage,
        json_object('inputTokens',COUNT(input),'outputTokens',COUNT(output),'totalTokens',COUNT(total) FILTER(WHERE NOT estimated_usage),
            'cachedInputTokens',COUNT(cached),'cacheWriteInputTokens',COUNT(written),
            'reasoningOutputTokens',COUNT(reasoning),'costUsd',COUNT(cost),'durationMs',COUNT(duration)) AS coverage
        FROM values_by_turn GROUP BY provider,model ORDER BY SUM(total) DESC,provider,model")
        .bind(owner).bind(chat).bind(area).fetch_all(db).await?;
    rows.iter().map(|r| Ok(json!({
        "provider":r.try_get::<&str,_>("provider").ok(),"model":r.try_get::<&str,_>("model").ok(),
        "turns":r.get::<i64,_>("turns"),"reported":r.get::<i64,_>("reported_turns"),
        "estimates":r.get::<Option<i64>,_>("estimates"),"partial":r.get::<i64,_>("partial"),
        "usage":read_json(r.get("usage"))?,"coverage":read_json(r.get("coverage"))?
    }))).collect()
}
