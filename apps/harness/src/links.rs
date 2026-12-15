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
    let rows = sqlx::query(
        "SELECT p.message, CASE WHEN p.message=j.id||':result' THEN j.snapshot END AS legacy
         FROM message_pins p JOIN jobs j ON j.id=p.job WHERE j.chat=?",
    )
    .bind(chat)
    .fetch_all(db)
    .await?;
    let mut pins = HashSet::new();
    for row in rows {
        let mut id: String = row.get("message");
        if let Some(data) = row.get::<Option<&str>, _>("legacy")
            && let Some(target) = legacy_target(job_id(&id), &read_json(data)?)
        {
            id = target;
        }
        pins.insert(id);
    }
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

// Earlier versions rendered an aggregate as a second answer. Resolve old
// bookmarks to the same visible message without rewriting stored chat links.
fn legacy_target(job: &str, s: &Value) -> Option<String> {
    let result = s["result"]["text"].as_str()?;
    if result.is_empty() || answer::extra(s).is_some() {
        return None;
    }
    let target = answer::target(s)?;
    Some(format!("{job}:message:{}", target["id"]))
}

struct Source {
    text: String,
    alias: Option<String>,
}

// Resolve just this turn. Tool calls, system messages, pending prompts,
// attachments and outputs are not valid quotation sources.
async fn source(
    db: &mut SqliteConnection,
    owner: &str,
    chat: &str,
    message: &str,
) -> Result<Source> {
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
        return Ok(Source {
            text: row.get("text"),
            alias: None,
        });
    }
    let snapshot = read_json(row.get::<Option<&str>, _>("snapshot").ok_or_else(missing)?)?;
    let legacy = format!("{job}:result");
    let target = legacy_target(job, &snapshot);
    if message == legacy && target.is_some() {
        // A consultation already open in an older client can quote an excerpt
        // from the original aggregate. Validate it against that exact text.
        return Ok(Source {
            text: snapshot["result"]["text"]
                .as_str()
                .ok_or_else(missing)?
                .into(),
            alias: target,
        });
    }
    let mut messages = vec![];
    api::transcript(&mut messages, job, &snapshot);
    let text = messages
        .iter()
        .find(|m| m["id"] == message && m["role"] == "assistant")
        .and_then(|m| m["text"].as_str())
        .map(str::to_owned)
        .ok_or_else(missing)?;
    Ok(Source {
        text,
        alias: (target.as_deref() == Some(message)).then_some(legacy),
    })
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
    let source = source(&mut tx, &actor.user, &chat, message).await?;
    if pinned {
        sqlx::query("INSERT INTO message_pins(job,message) VALUES(?,?) ON CONFLICT DO NOTHING")
            .bind(job_id(message))
            .bind(message)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query("DELETE FROM message_pins WHERE job=? AND message IN (?,?)")
            .bind(job_id(message))
            .bind(message)
            .bind(source.alias)
            .execute(&mut *tx)
            .await?;
    }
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
        source(&mut db, &actor.user, &parent, message).await?.text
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
