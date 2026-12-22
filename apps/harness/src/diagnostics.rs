//! Diagnostics are scoped to one owner. Only an explicit detail request
//! reads tool arguments and results back into the browser.
use super::*;
use auth::Actor;
use axum::{
    Extension,
    extract::{Path as Param, Query, State},
};
use sqlx::{Row, SqliteConnection};

mod migration;
mod part;
mod quota;
mod retention;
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
        if let Some(part) = input {
            part.save(db, seq, "input", true).await?;
        }
        if let Some(part) = Part::output(tool) {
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
        "SELECT id,seq,state,prompt_bytes,reply_bytes,input_tokens,output_tokens,estimated_usage,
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
        i.bytes AS input_size,o.bytes AS output_size,i.stored AS input_stored,o.stored AS output_stored,
        i.tokens AS input_tokens,o.tokens AS output_tokens,i.token_source AS input_source,o.token_source AS output_source,
        COALESCE(i.clipped,0) AS input_clipped,COALESCE(o.clipped,0) AS output_clipped,
        COALESCE(o.summary,0) AS summary FROM jobs j JOIN diagnostic_calls d ON d.job=j.id
        JOIN diagnostic_runs r ON r.job=j.id
        LEFT JOIN diagnostic_parts i ON i.call=d.seq AND i.side='input'
        LEFT JOIN diagnostic_parts o ON o.call=d.seq AND o.side='output'
        WHERE j.chat=? AND j.seq>=? AND j.seq<? AND j.state<>'queued' ORDER BY j.seq,d.seq",
    )
    .bind(&id)
    .bind(start)
    .bind(before)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut grouped: HashMap<String, Vec<Value>> = HashMap::new();
    for row in calls {
        grouped.entry(row.get("job")).or_default().push(json!({
            "id":row.get::<i64,_>("seq"), "name":row.get::<&str,_>("name"),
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
            "context":{"used":tokens("used"),"max":tokens("maximum").filter(|n|*n>0),
                "estimated":row.get::<bool,_>("estimated")},
            "partial":row.get::<bool,_>("partial"), "calls":tools}),
        );
    }
    Ok(Json(
        json!({"title":title,"turns":turns,"more":rows.len()>100}),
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
    let rows = sqlx::query(
        "WITH members AS (
            SELECT c.id,c.title,c.updated FROM area_chats ac JOIN chats c ON ac.chat=c.id
            WHERE ac.area=? AND c.owner=?
        ), tools AS (
            SELECT d.job,COUNT(*) AS calls,SUM(d.state='failed') AS errors,
              SUM(COALESCE(i.tokens,(COALESCE(i.bytes,i.stored)+3)/4,0)
                  +COALESCE(o.tokens,(COALESCE(o.bytes,o.stored)+3)/4,0)) AS tokens
            FROM members m JOIN jobs j ON j.chat=m.id JOIN diagnostic_calls d ON d.job=j.id
            LEFT JOIN diagnostic_parts i ON i.call=d.seq AND i.side='input'
            LEFT JOIN diagnostic_parts o ON o.call=d.seq AND o.side='output'
            GROUP BY d.job
        ), usage AS (
            SELECT t.chat,t.id,t.estimated_usage,
              CASE WHEN typeof(t.input_tokens)='integer' AND t.input_tokens>=0
                    AND typeof(t.output_tokens)='integer' AND t.output_tokens>=0
                    THEN t.input_tokens+t.output_tokens END AS reported,
              (t.prompt_bytes+3)/4 + COALESCE(d.tokens,0) + (t.reply_bytes+3)/4 AS estimate,
              COALESCE(d.calls,json_array_length(t.snapshot,'$.tools')) AS calls,
              COALESCE(d.errors,(SELECT COUNT(*) FROM json_each(t.snapshot,'$.tools')
                  WHERE type='object' AND json_extract(value,'$.state')='failed')) AS errors
            FROM members m JOIN diagnostic_turns t ON m.id=t.chat LEFT JOIN tools d ON d.job=t.id
        )
        SELECT m.id,m.title,COUNT(u.id) AS turns,
            COALESCE(SUM(COALESCE(u.reported,u.estimate)),0) AS tokens,
            MAX(u.id IS NOT NULL AND (u.estimated_usage OR u.reported IS NULL)) AS estimated,
            COALESCE(SUM(u.calls),0) AS calls,COALESCE(SUM(u.errors),0) AS errors
        FROM members m LEFT JOIN usage u ON u.chat=m.id GROUP BY m.id ORDER BY m.updated DESC",
    )
    .bind(&id)
    .bind(&actor.user)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let chats:Vec<_>=rows.iter().map(|row|json!({
        "id":row.get::<&str,_>("id"), "title":row.get::<&str,_>("title"),"turns":row.get::<i64,_>("turns"),
        "calls":row.get::<i64,_>("calls"),"errors":row.get::<i64,_>("errors"),
        "tokens":row.get::<i64,_>("tokens"),"estimated":row.get::<bool,_>("estimated")
    })).collect();
    Ok(Json(json!({"title":title,"chats":chats})))
}
