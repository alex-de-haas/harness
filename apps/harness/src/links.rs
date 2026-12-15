//! Manual consultations and message bookmarks use the same local message
//! identifiers as the timeline. Never look up an arbitrary provider message.
use super::*;
use auth::Actor;
use axum::{
    Extension,
    extract::{Path as Param, State},
};
use sqlx::{Row, SqliteConnection};
use std::collections::HashSet;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/chats/{id}/pin", post(pin))
        .route("/api/chats/{id}/consult", post(consult))
}

pub async fn history(
    db: &mut SqliteConnection,
    owner: &str,
    chat: &str,
    result: &mut Value,
) -> Result<()> {
    let rows = sqlx::query(
        "SELECT c.id,c.title,l.kind,l.child=? AS is_parent FROM chat_links l
         JOIN chats c ON c.id=CASE WHEN l.child=? THEN l.parent ELSE l.child END
         WHERE (l.child=? OR l.parent=?) AND c.owner=?
         ORDER BY is_parent DESC,c.updated DESC",
    )
    .bind(chat)
    .bind(chat)
    .bind(chat)
    .bind(chat)
    .bind(owner)
    .fetch_all(&mut *db)
    .await?;
    result["links"] = Value::Array(
        rows.iter()
            .map(|r| {
                json!({
                    "id": r.get::<&str,_>("id"), "title": r.get::<&str,_>("title"),
                    "parent": r.get::<bool,_>("is_parent"), "kind": r.get::<&str,_>("kind")
                })
            })
            .collect(),
    );
    let pins: HashSet<String> = sqlx::query_scalar(
        "SELECT p.message FROM message_pins p JOIN jobs j ON j.id=p.job WHERE j.chat=?",
    )
    .bind(chat)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect();
    if !pins.is_empty()
        && let Some(messages) = result["messages"].as_array_mut()
    {
        for message in messages {
            if matches!(message["role"].as_str(), Some("assistant" | "user"))
                && message["id"].as_str().is_some_and(|id| pins.contains(id))
            {
                message["pinned"] = json!(true);
            }
        }
    }
    Ok(())
}

fn job_id(message: &str) -> &str {
    message.split(':').next().unwrap_or_default()
}

// Resolve just this turn. Tool calls, system messages, pending prompts,
// attachments and outputs are not valid quotation sources.
async fn source(
    db: &mut SqliteConnection,
    owner: &str,
    chat: &str,
    message: &str,
) -> Result<String> {
    let job = job_id(message);
    let row = sqlx::query(
        "SELECT j.text,j.snapshot FROM jobs j JOIN chats c ON c.id=j.chat
         WHERE c.owner=? AND c.id=? AND j.id=? AND j.state!='queued'",
    )
    .bind(owner)
    .bind(chat)
    .bind(job)
    .fetch_one(db)
    .await?;
    if message == job {
        return Ok(row.get("text"));
    }
    let snapshot = row.get::<Option<&str>, _>("snapshot").ok_or_else(missing)?;
    let mut messages = vec![];
    api::transcript(&mut messages, job, &read_json(snapshot)?);
    messages
        .iter()
        .find(|m| m["id"] == message && m["role"] == "assistant")
        .and_then(|m| m["text"].as_str())
        .map(str::to_owned)
        .ok_or_else(missing)
}

async fn pin(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param(chat): Param<String>,
    Json(body): Json<Value>,
) -> Reply {
    let message = api::field(&body, "messageId", 2048)?;
    let pinned = body["pinned"].as_bool().ok_or_else(bad)?;
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    source(&mut tx, &actor.user, &chat, message).await?;
    let query = if pinned {
        "INSERT INTO message_pins(job,message) VALUES(?,?) ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM message_pins WHERE job=? AND message=?"
    };
    sqlx::query(query)
        .bind(job_id(message))
        .bind(message)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    ok()
}

async fn consult(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param(parent): Param<String>,
    Json(body): Json<Value>,
) -> Reply {
    let message = api::field(&body, "messageId", 2048)?;
    let question = api::field(&body, "prompt", 524288)?.trim();
    let quote = api::field(&body, "quote", 524288)?;
    let original = {
        let mut db = app.db.acquire().await?;
        source(&mut db, &actor.user, &parent, message).await?
    };
    if !original.contains(quote)
        && !original
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .contains(quote)
    {
        return Err(conflict(
            "Текст сообщения изменился. Выберите цитату заново.",
        ));
    }
    let text = format!(
        "{question}\n\nЦитата для обсуждения\n> {}",
        quote.replace('\n', "\n> ")
    );
    if text.len() > 524288 {
        return Err(Problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Сократите вопрос или цитату",
        ));
    }
    // Only the visible excerpt and the operator's question are sent. The
    // normal child submission validates the selection and inherits membership.
    let command = json!({
        "requestId":body["requestId"],"connectionId":body["connectionId"],
        "profileId":body["profileId"],"model":body["model"],"effort":body["effort"],
        "workspaceId":body["workspaceId"],"text":text,
        "title":question
    });
    api::submit_child(app, actor, parent, "consult", Some(message), command).await
}
