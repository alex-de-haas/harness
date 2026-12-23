//! Diagnostics are scoped to one owner. Only an explicit detail request
//! reads tool arguments and results back into the browser.
use super::*;
use auth::Actor;
use axum::{
    Extension,
    extract::{Path as Param, Query, State},
};
use sqlx::{Row, SqliteConnection};

mod mcp;
mod migration;
mod part;
mod quota;
mod retention;
pub(crate) use retention::sweep;
mod model;
mod statistics;
pub(crate) mod tokenize;
pub(crate) use mcp::handle as mcp;
pub use migration::initialize;
use part::Part;

pub fn routes() -> Router<App> {
    Router::new()
        .route(
            "/api/settings/diagnostics",
            get(retention::get).put(retention::save),
        )
        .route("/api/settings/diagnostics/clear", post(retention::clear))
        .route("/api/chats/{id}/diagnostics", get(chat))
        .route(
            "/api/chats/{id}/diagnostics/requests/{job}",
            get(model::requests),
        )
        .route("/api/chats/{id}/diagnostics/{call}", get(detail))
        .route("/api/chats/{id}/usage", get(quota::usage))
        .route("/api/workspaces/{id}/diagnostics", get(area))
}

// Context describes the last model window, not the sum of billed tokens.
pub fn metrics(snapshot: &Value) -> Value {
    let usage = &snapshot["latestContext"]["usage"];
    json!({
        "used":usage["usedTokens"].as_u64(),
        "max":usage["maxTokens"].as_u64().filter(|n| *n>0),
        "estimated":usage["estimated"] != false,
        "asOf":usage["observedAt"].as_str(),
        "stale":snapshot["freshness"] == "last_known"
    })
}

fn terminal(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "cancelled")
}

pub async fn observe(db: &mut SqliteConnection, job: &str, snapshot: &Value) -> Result<()> {
    let Some(tools) = snapshot["tools"].as_array().filter(|v| !v.is_empty()) else {
        return Ok(());
    };
    sqlx::query(
        "INSERT OR IGNORE INTO diagnostic_runs(job,finished)
        SELECT id,CASE WHEN state IN ('succeeded','cancelled','failed') THEN unixepoch() END
        FROM jobs WHERE id=?",
    )
    .bind(job)
    .execute(&mut *db)
    .await?;
    if sqlx::query_scalar::<_, bool>("SELECT cleared FROM diagnostic_runs WHERE job=?")
        .bind(job)
        .fetch_one(&mut *db)
        .await?
    {
        return Ok(());
    }
    let limit: i64 = sqlx::query_scalar(
        "SELECT COALESCE(p.kib,8)*1024 FROM jobs j
        JOIN chats c ON c.id=j.chat LEFT JOIN diagnostic_policy p ON p.owner=c.owner WHERE j.id=?",
    )
    .bind(job)
    .fetch_one(&mut *db)
    .await?;
    let descriptors = snapshot["latestContext"]["usage"]["mcp"]["tools"].as_array();
    for tool in tools {
        // Retained summaries have no payload. Their detailed records were
        // committed when those calls were still present in the provider window.
        if tool["retainedSummary"] == true {
            continue;
        }
        let (Some(key), Some(name)) = (tool["id"].as_str(), tool["name"].as_str()) else {
            continue;
        };
        let agent = tool["source"]["agentId"].as_str().unwrap_or("root");
        let command = &tool["command"];
        let state = tool["state"].as_str().unwrap_or("unknown");
        let input = Part::input(tool);
        let signature = input
            .as_ref()
            .and_then(|p| p.signature(&snapshot["ref"]["provider"], name, &tool["input"]));
        let descriptor = descriptors.and_then(|rows| {
            let mut matching = rows.iter().filter(|r| r["name"] == name);
            let tokens = matching.next()?["tokens"].as_i64()?;
            (tokens >= 0 && matching.next().is_none()).then_some(tokens)
        });
        let seq: i64 = sqlx::query_scalar(
            "INSERT INTO diagnostic_calls
            (job,tool,agent,name,state,duration,exit_code,signature,descriptor_tokens)
            VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(job,agent,tool) DO UPDATE SET
            state=CASE WHEN state IN ('completed','failed','cancelled') AND excluded.state IN ('running','unknown')
                THEN state ELSE excluded.state END, duration=COALESCE(excluded.duration,duration),
            exit_code=COALESCE(excluded.exit_code,exit_code),
            signature=COALESCE(signature,excluded.signature),
            descriptor_tokens=COALESCE(excluded.descriptor_tokens,descriptor_tokens)
            RETURNING seq",
        )
        .bind(job)
        .bind(key)
        .bind(agent)
        .bind(name)
        .bind(state)
        .bind(
            command["durationMs"]
                .as_i64()
                .or_else(|| tool["durationMs"].as_i64())
                .filter(|v| *v >= 0),
        )
        .bind(command["exitCode"].as_i64())
        .bind(signature)
        .bind(descriptor)
        .fetch_one(&mut *db)
        .await?;
        let transfer = &tool["transfer"];
        if transfer.is_object()
            || tool["toolSource"].is_string()
            || tool["modelBytes"].is_number()
            || tool["responseTruncated"].is_boolean()
        {
            let truncated = match (
                tool["responseTruncated"].as_bool(),
                transfer["bridgeTruncated"].as_bool(),
            ) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), _) => Some(false),
                _ => None,
            };
            sqlx::query("INSERT INTO diagnostic_transfer AS t
                (call,source,original,bridge,model,deduplicated,response_clipped) VALUES(?,?,?,?,?,?,?)
                ON CONFLICT(call) DO UPDATE SET source=COALESCE(excluded.source,t.source),
                original=COALESCE(excluded.original,t.original),bridge=COALESCE(excluded.bridge,t.bridge),
                model=COALESCE(excluded.model,t.model),deduplicated=COALESCE(excluded.deduplicated,t.deduplicated),
                response_clipped=COALESCE(excluded.response_clipped,t.response_clipped)")
                .bind(seq).bind(tool["toolSource"].as_str().filter(|v|v.len()<=128))
                .bind(transfer["originalBytes"].as_i64().filter(|v| *v>=0))
                .bind(transfer["bridgeBytes"].as_i64().filter(|v| *v>=0))
                .bind(tool["modelBytes"].as_i64().filter(|v| *v>=0))
                .bind(transfer["deduplicated"].as_bool()).bind(truncated)
                .execute(&mut *db).await?;
        }
        if let Some(mut part) = input {
            part.limit(limit as usize);
            part.save(db, seq, "input", true).await?;
        }
        if let Some(mut part) = Part::output(tool) {
            part.limit(limit as usize);
            part.save(db, seq, "output", terminal(state)).await?;
        }
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct Page {
    before: Option<String>,
}

// Keep large histories bounded and let the operator load earlier turns.
async fn chat(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param(id): Param<String>,
    Query(page): Query<Page>,
) -> Reply {
    let mut tx = app.db.begin().await?;
    let title: String = sqlx::query_scalar("SELECT title FROM chats WHERE id=? AND owner=?")
        .bind(&id)
        .bind(&actor.user)
        .fetch_one(&mut *tx)
        .await?;
    let before: i64 = match page.before {
        Some(job) => {
            sqlx::query_scalar("SELECT seq FROM jobs WHERE chat=? AND id=?")
                .bind(&id)
                .bind(job)
                .fetch_one(&mut *tx)
                .await?
        }
        None => i64::MAX,
    };
    let rows = sqlx::query(
        "SELECT id,seq,state,prompt_bytes,reply_bytes,input_tokens,output_tokens,total_tokens,estimated_usage,
        local_input,local_output,provider,model,counters,partial_usage,
        json_array_length(snapshot,'$.modelRequests') AS request_count,
        snapshot->>'requestsTruncated' IS 1 AS requests_truncated,
        CAST(json_extract(snapshot,'$.observedAt') AS TEXT) AS observed,
        json_extract(snapshot,'$.latestContext.usage.usedTokens') AS used,
        json_extract(snapshot,'$.latestContext.usage.maxTokens') AS maximum,
        json_extract(snapshot,'$.latestContext.usage.estimated') IS NOT 0 AS estimated,
        json_extract(snapshot,'$.coverage.tools') IS 'truncated' OR
        json_extract(snapshot,'$.coverage.messages') IS 'truncated' AS partial,
        CASE WHEN NOT EXISTS (SELECT 1 FROM diagnostic_calls c WHERE c.job=t.id)
            THEN json_extract(snapshot,'$.tools') END AS legacy
        FROM diagnostic_turns t WHERE chat=? AND seq<? ORDER BY seq DESC LIMIT 101",
    )
    .bind(&id)
    .bind(before)
    .fetch_all(&mut *tx)
    .await?;
    let start = rows
        .get(99)
        .or_else(|| rows.last())
        .map_or(0, |row| row.get::<i64, _>("seq"));
    let calls = sqlx::query(
        "SELECT d.seq,d.job,name,agent,d.state,duration,signature,r.cleared,exit_code,descriptor_tokens,
        x.source,x.original,x.bridge,x.model AS model_bytes,x.deduplicated,x.response_clipped,
        i.bytes AS input_size,o.bytes AS output_size,i.stored AS input_stored,o.stored AS output_stored,
        i.tokens AS input_tokens,o.tokens AS output_tokens,i.token_source AS input_source,o.token_source AS output_source,
        COALESCE(i.clipped,0) AS input_clipped,COALESCE(o.clipped,0) AS output_clipped,
        COALESCE(o.summary,0) AS summary FROM jobs j JOIN diagnostic_calls d ON d.job=j.id
        JOIN diagnostic_runs r ON r.job=j.id
        LEFT JOIN diagnostic_parts i ON i.call=d.seq AND i.side='input'
        LEFT JOIN diagnostic_parts o ON o.call=d.seq AND o.side='output'
        LEFT JOIN diagnostic_transfer x ON x.call=d.seq
        WHERE j.chat=? AND j.seq>=? AND j.seq<? AND j.state<>'queued' ORDER BY j.seq,d.seq",
    )
    .bind(&id)
    .bind(start)
    .bind(before)
    .fetch_all(&mut *tx)
    .await?;
    let models = model::groups(&mut tx, &actor.user, Some(&id), None).await?;
    tx.commit().await?;
    let mut grouped: HashMap<String, Vec<Value>> = HashMap::new();
    for row in calls {
        grouped.entry(row.get("job")).or_default().push(json!({
            "id":row.get::<i64,_>("seq"), "name":row.get::<&str,_>("name"),
            "agent":row.get::<&str,_>("agent"),"source":row.get::<Option<&str>,_>("source"),
            "originalBytes":row.get::<Option<i64>,_>("original"),"bridgeBytes":row.get::<Option<i64>,_>("bridge"),
            "modelBytes":row.get::<Option<i64>,_>("model_bytes"),"deduplicated":row.get::<Option<bool>,_>("deduplicated"),
            "responseTruncated":row.get::<Option<bool>,_>("response_clipped"),
            "child":row.get::<&str,_>("agent")!="root", "state":row.get::<&str,_>("state"),
            "duration":row.get::<Option<i64>,_>("duration"), "signature":row.get::<Option<&str>,_>("signature"),
            "input":row.get::<Option<i64>,_>("input_size"),"output":row.get::<Option<i64>,_>("output_size"),
            "inputStored":row.get::<Option<i64>,_>("input_stored"),"outputStored":row.get::<Option<i64>,_>("output_stored"),
            "inputTokens":row.get::<Option<i64>,_>("input_tokens"),"outputTokens":row.get::<Option<i64>,_>("output_tokens"),
            "inputSource":row.get::<Option<&str>,_>("input_source"),"outputSource":row.get::<Option<&str>,_>("output_source"),
            "inputTruncated":row.get::<bool,_>("input_clipped"),"outputTruncated":row.get::<bool,_>("output_clipped"),
            "cleared":row.get::<bool,_>("cleared"),
            "exitCode":row.get::<Option<i64>,_>("exit_code"),
            "descriptorTokens":row.get::<Option<i64>,_>("descriptor_tokens"),
            "truncated":row.get::<bool,_>("input_clipped")||row.get::<bool,_>("output_clipped"),"summary":row.get::<bool,_>("summary")
        }));
    }
    let mut turns = vec![];
    for row in rows.iter().take(100).rev() {
        let job = row.get::<&str, _>("id");
        let mut tools = grouped.remove(job).unwrap_or_default();
        if let Some(raw) = row.get::<Option<&str>, _>("legacy") {
            for t in read_json(raw)?.as_array().into_iter().flatten() {
                tools.push(
                    json!({"name":t["name"].as_str(),"duration":t["durationMs"].as_u64(),
                    "state":t["state"].as_str(),"legacy":true}),
                );
            }
        }
        let tokens = |field: &str| {
            row.try_get::<Option<i64>, _>(field)
                .ok()
                .flatten()
                .filter(|v| *v >= 0)
        };
        turns.push(
            json!({"id":job,"observed":row.get::<Option<&str>,_>("observed"),
            "state":row.get::<&str,_>("state"),
            "input":row.get::<i64,_>("prompt_bytes"), "output":row.get::<i64,_>("reply_bytes"),
            "inputTokens":tokens("input_tokens"), "outputTokens":tokens("output_tokens"),
            "estimated":row.get::<bool,_>("estimated_usage"),
            "totalTokens":tokens("total_tokens"),"localInput":tokens("local_input"),"localOutput":tokens("local_output"),
            "provider":row.try_get::<&str,_>("provider").ok(),"model":row.try_get::<&str,_>("model").ok(),
            "usage":model::fields(row.try_get::<&str,_>("counters").ok()),
            "partialUsage":row.get::<bool,_>("partial_usage"),
            "requests":tokens("request_count"),"requestsTruncated":row.get::<bool,_>("requests_truncated"),
            "context":{"used":tokens("used"),"max":tokens("maximum").filter(|n|*n>0),
                "estimated":row.get::<bool,_>("estimated")},
            "partial":row.get::<bool,_>("partial"), "calls":tools}),
        );
    }
    Ok(Json(
        json!({"title":title,"turns":turns,"more":rows.len()>100,"models":models}),
    ))
}

async fn detail(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param((id, seq)): Param<(String, i64)>,
) -> Reply {
    let row = sqlx::query(
        "SELECT a.body AS arguments,b.body AS output,exit_code,descriptor_tokens,r.cleared,
            i.head_bytes AS input_head,o.head_bytes AS output_head,
            COALESCE(i.clipped,0) AS input_clipped,COALESCE(o.clipped,0) AS output_clipped
        FROM diagnostic_calls d JOIN jobs j ON d.job=j.id JOIN chats c ON c.id=j.chat
        JOIN diagnostic_runs r ON r.job=j.id
        LEFT JOIN diagnostic_parts i ON i.call=d.seq AND i.side='input'
        LEFT JOIN diagnostic_parts o ON o.call=d.seq AND o.side='output'
        LEFT JOIN diagnostic_fragments a ON a.call=i.call AND a.side=i.side
        LEFT JOIN diagnostic_fragments b ON b.call=o.call AND b.side=o.side
        WHERE c.owner=? AND c.id=? AND d.seq=?",
    )
    .bind(actor.user)
    .bind(id)
    .bind(seq)
    .fetch_one(&app.db)
    .await?;
    Ok(Json(
        json!({"arguments":row.get::<Option<&str>,_>("arguments"),
        "output":row.get::<Option<&str>,_>("output"),
        "inputHeadBytes":row.get::<Option<i64>,_>("input_head"),"outputHeadBytes":row.get::<Option<i64>,_>("output_head"),
        "inputTruncated":row.get::<bool,_>("input_clipped"),"outputTruncated":row.get::<bool,_>("output_clipped"),
        "cleared":row.get::<bool,_>("cleared"),
        "exitCode":row.get::<Option<i64>,_>("exit_code"),
        "descriptorTokens":row.get::<Option<i64>,_>("descriptor_tokens")}),
    ))
}

async fn area(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param(id): Param<String>,
) -> Reply {
    let mut tx = app.db.begin().await?;
    let title: String = sqlx::query_scalar("SELECT title FROM areas WHERE owner=? AND id=?")
        .bind(&actor.user)
        .bind(&id)
        .fetch_one(&mut *tx)
        .await?;
    let rows = sqlx::query(concat!(
        include_str!("diagnostics/usage.sql"),
        "SELECT m.id,m.title,COUNT(u.id) AS turns,
            SUM(u.total) AS tokens,
            SUM(u.total) FILTER(WHERE NOT u.estimated) AS reported,
            SUM(u.total) FILTER(WHERE u.estimated) AS estimated_tokens,
            SUM(u.partial_usage) AS partial,
            COALESCE(MAX(u.estimated),0) AS estimated,
            COALESCE(SUM(u.calls),0) AS calls,COALESCE(SUM(u.errors),0) AS errors
        FROM members m LEFT JOIN usage u ON u.chat=m.id GROUP BY m.id ORDER BY m.updated DESC",
    ))
    .bind(&actor.user)
    .bind(None::<&str>)
    .bind(&id)
    .bind(0_i64)
    .bind(i64::MAX)
    .fetch_all(&mut *tx)
    .await?;
    let models = model::groups(&mut tx, &actor.user, None, Some(&id)).await?;
    tx.commit().await?;
    let chats:Vec<_>=rows.iter().map(|row|json!({
        "id":row.get::<&str,_>("id"), "title":row.get::<&str,_>("title"),"turns":row.get::<i64,_>("turns"),
        "calls":row.get::<i64,_>("calls"),"errors":row.get::<i64,_>("errors"),
        "reportedTokens":row.get::<Option<i64>,_>("reported"),
        "estimatedTokens":row.get::<Option<i64>,_>("estimated_tokens"),
        "partialTurns":row.get::<Option<i64>,_>("partial"),
        "tokens":row.get::<Option<i64>,_>("tokens"),"estimated":row.get::<bool,_>("estimated")
    })).collect();
    Ok(Json(json!({"title":title,"chats":chats,"models":models})))
}
