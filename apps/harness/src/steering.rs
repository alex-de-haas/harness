//! A live prompt starts as a durable control for one immutable run. Keep its
//! original place in jobs for search, pins and FIFO fallback. A lost receipt
//! must never change it into a second native turn.
use super::*;
use auth::Actor;
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

pub async fn supported(db: &mut SqliteConnection, run: &str, snapshot: &Value) -> Result<bool> {
    let active = snapshot["liveInput"] == true
        && snapshot["state"] == "running"
        && snapshot["phase"] == "executing"
        && snapshot["stopConfirmed"] != true
        && snapshot["generation"].is_string()
        && snapshot["revision"].is_string()
        && !recovery::uncertain(snapshot);
    // The parent receives the assigned turn's final answer, including its
    // decision continuations. Ordinary messages in the child chat are private.
    Ok(active
        && !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM assignment_turns WHERE job=?)",
        )
        .bind(run)
        .fetch_one(db)
        .await?)
}

// A stream can grow after we accepted input. Anchor to the last observed
// message rather than appending all updates after the final answer.
pub fn interleave(messages: &mut Vec<Value>, inputs: Vec<(String, String, Value)>) {
    if inputs.is_empty() {
        return;
    }
    let positions: HashMap<&str, usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(i, m)| Some((m["id"].as_str()?, i)))
        .collect();
    let mut after = HashMap::<usize, Vec<Value>>::new();
    for (source, anchor, message) in inputs {
        if let Some(position) = positions
            .get(anchor.as_str())
            .or_else(|| positions.get(source.as_str()))
        {
            after.entry(*position).or_default().push(message);
        }
    }
    for (index, message) in std::mem::take(messages).into_iter().enumerate() {
        messages.push(message);
        if let Some(updates) = after.remove(&index) {
            messages.extend(updates);
        }
    }
}

// Called inside enqueue's BEGIN IMMEDIATE. Neither the browser nor an old
// capability list can opt into live input on behalf of the current run.
pub async fn stage(db: &mut SqliteConnection, chat: &str, job: &str) -> Result<bool> {
    let Some((source, data)) = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT r.id,CASE WHEN r.state='running' THEN r.snapshot END FROM jobs r JOIN jobs j ON j.chat=r.chat
         WHERE r.chat=? AND j.id=? AND r.selection=j.selection
           AND (r.state='running' AND r.binding IS NOT NULL OR
                r.state='starting' AND NOT EXISTS(SELECT 1 FROM decision_replies WHERE job=r.id))
           AND NOT EXISTS(SELECT 1 FROM assignment_turns WHERE job=r.id)
           AND NOT EXISTS(SELECT 1 FROM jobs q WHERE q.chat=r.chat AND q.state='queued' AND q.id!=j.id)
           AND NOT EXISTS(SELECT 1 FROM input_files f WHERE f.job=j.id)
           AND NOT EXISTS(SELECT 1 FROM input_apps a WHERE a.job=j.id)",
    )
    .bind(chat)
    .bind(job)
    .fetch_optional(&mut *db)
    .await?
    else {
        return Ok(false);
    };
    let snapshot = data
        .as_deref()
        .map(read_json)
        .transpose()?
        .unwrap_or_default();
    if recovery::uncertain(&snapshot) || snapshot["stopConfirmed"] == true {
        return Ok(false);
    }
    if supported(db, &source, &snapshot).await? {
        reserve(db, &source, job, &snapshot).await?;
    } else {
        // The provider may still be preparing the run or resolving a question.
        // Remember the original run, never infer eligibility from queue order later.
        sqlx::query("INSERT INTO pending_live_inputs(job,source,generation) VALUES(?,?,?)")
            .bind(job)
            .bind(&source)
            .bind(snapshot["generation"].as_str())
            .execute(db)
            .await?;
    }
    Ok(true)
}

// Called in the same write transaction as the new provider snapshot. Editing
// or cancelling the queued message removes its candidacy via the foreign key.
pub async fn reconsider(db: &mut SqliteConnection, source: &str, snapshot: &Value) -> Result<()> {
    let Some((job, generation)) = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT job,generation FROM pending_live_inputs WHERE source=?",
    )
    .bind(source)
    .fetch_optional(&mut *db)
    .await?
    else {
        return Ok(());
    };
    let observed = snapshot["generation"].as_str();
    let same_run = generation.is_none() || generation.as_deref() == observed;
    if same_run && !supported(db, source, snapshot).await? {
        if generation.is_none() && observed.is_some() {
            sqlx::query("UPDATE pending_live_inputs SET generation=? WHERE job=?")
                .bind(observed)
                .bind(&job)
                .execute(db)
                .await?;
        }
        return Ok(());
    }
    // An explicit rejection must be final, even if live input later reopens.
    sqlx::query("DELETE FROM pending_live_inputs WHERE job=?")
        .bind(&job)
        .execute(&mut *db)
        .await?;
    if same_run {
        reserve(db, source, &job, snapshot).await?;
    }
    Ok(())
}

async fn reserve(
    db: &mut SqliteConnection,
    source: &str,
    job: &str,
    snapshot: &Value,
) -> Result<()> {
    let mut existing = Vec::new();
    api::transcript(&mut existing, source, snapshot);
    let anchor = existing
        .last()
        .and_then(|m| m["id"].as_str())
        .unwrap_or(source);
    sqlx::query("INSERT INTO live_inputs(job,source,generation,revision,anchor) VALUES(?,?,?,?,?)")
        .bind(job)
        .bind(source)
        .bind(snapshot["generation"].as_str())
        .bind(snapshot["revision"].as_str())
        .bind(anchor)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn deliver(app: &App, actor: &Actor, row: &SqliteRow) -> Result<()> {
    let job = row.get::<&str, _>("id");
    let source = row.get::<&str, _>("live_source");
    let provider = read_json(row.get("live_provider"))?;
    let agent = app.core.agent(&actor.token, &provider)?;
    let body = json!({
        "requestId":job, "command":"steer", "text":row.get::<&str,_>("text"),
        "expectedGeneration":row.get::<&str,_>("live_generation"),
        "expectedRevision":row.get::<&str,_>("live_revision")
    });
    let state = match agent.control(source, &body).await {
        Ok(receipt) if receipt["state"] == "applied" => "succeeded",
        Ok(receipt) if receipt["state"] == "rejected" => "queued",
        Err(e)
            if e.status() == Some(409)
                && matches!(e.code(), "revision_mismatch" | "run_fenced") =>
        {
            "queued"
        }
        // A terminal unknown receipt means the provider itself cannot tell
        // whether the message arrived. Do not retry it as a new prompt.
        Ok(receipt) if matches!(receipt["state"].as_str(), Some("unknown" | "superseded")) => {
            "failed"
        }
        // A 409 can also be from Core (for example provider_changed).
        // It is not proof of non-delivery to the original installation.
        Err(e) if matches!(e.status(), Some(400 | 403 | 404 | 409 | 410 | 413 | 422)) => "failed",
        // Even after the run ends, replay only this request id and body.
        // The provider checks for an existing receipt before run freshness.
        _ => {
            return Err(Problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "Проверяем доставку сообщения агенту.",
            ));
        }
    };
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    if state == "queued" {
        sqlx::query("DELETE FROM live_inputs WHERE job=?")
            .bind(job)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE jobs SET state=?,reason=?,retry_at=0 WHERE id=? AND state='queued'")
        .bind(state)
        .bind(if state == "queued" {
            "Агент не принял сообщение на текущем ходу"
        } else {
            ""
        })
        .bind(job)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE chats SET updated=? WHERE id=?")
        .bind(now())
        .bind(row.get::<&str, _>("chat"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    app.wake.notify_one();
    Ok(())
}
