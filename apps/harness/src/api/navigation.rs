use super::*;
use futures_util::TryStreamExt;
use std::collections::HashSet;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/search", post(search))
        .route("/api/attention", get(attention))
        .route("/api/appearance", get(appearance))
}

// Expose only presentation fields. Never proxy arbitrary URLs with Core credentials.
async fn appearance(State(app): State<App>) -> Reply {
    let directory = app.core.app_directory().await?;
    let mut apps = serde_json::Map::new();
    for entry in entries(&directory, "apps") {
        let Some(id) = entry["id"].as_str() else {
            continue;
        };
        let icon = entry["iconUrl"]
            .as_str()
            .filter(|path| path.starts_with(&format!("/api/apps/{id}/assets/")));
        apps.insert(id.into(), json!({"name":entry["displayName"],"icon":icon}));
    }
    Ok(Json(json!({"apps":apps,"origin":app.public})))
}

pub(super) fn decisions<'a>(job: &'a str, snapshot: &'a Value) -> impl Iterator<Item = Value> + 'a {
    entries(snapshot, "pending")
        .filter(|d| d.is_object())
        .map(move |d| {
            let mut decision = d.clone();
            decision["runId"] = json!(job);
            decision["generation"] = snapshot["generation"].clone();
            decision
        })
}

// The inbox does not need to load every chat (transcripts, files, usage and links).
async fn attention(State(app): State<App>, Extension(actor): Extension<Actor>) -> Reply {
    let mut rows = sqlx::query(
        "SELECT j.id,j.chat,j.snapshot FROM jobs j JOIN chats c ON c.id=j.chat
        WHERE c.owner=? AND j.pending>0 AND j.state='running' ORDER BY c.updated DESC",
    )
    .bind(actor.user)
    .fetch(&app.db);
    let mut items = vec![];
    while let Some(row) = rows.try_next().await? {
        let snapshot = read_json(row.get("snapshot"))?;
        let chat = row.get::<&str, _>("chat");
        if recovery::uncertain(&snapshot) {
            items.push(json!({"chatId":chat,"interrupted":true}));
            continue;
        }
        for item in decisions(row.get("id"), &snapshot) {
            items.push(json!({"chatId":chat,"decision":item}));
        }
    }
    Ok(Json(json!({"items":items})))
}

// Match only text visible in a conversation. SQLite NOCASE is ASCII-only.
// Map a Unicode lower-case match back to the original character positions.
fn excerpt(text: &str, query: &str) -> Option<String> {
    let index = text.to_lowercase().find(query)?;
    let mut bytes = 0;
    let offset = text
        .chars()
        .take_while(|c| {
            if bytes >= index {
                return false;
            }
            bytes += c.to_lowercase().map(char::len_utf8).sum::<usize>();
            true
        })
        .count();
    let start = offset.saturating_sub(36);
    let mut chars = text.chars().skip(start);
    let mut result = String::new();
    if start > 0 {
        result.push('…')
    }
    result.extend(chars.by_ref().take(100 + query.chars().count()));
    if chars.next().is_some() {
        result.push('…')
    }
    Some(result)
}

async fn search(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Json(body): Json<Value>,
) -> Reply {
    let query = field(&body, "query", 1024)?.trim().to_lowercase();
    if query.is_empty() {
        return Err(bad());
    }
    let mut found = HashSet::new();
    let mut hits = vec![];
    // Stream one run at a time. Avoid sorting large snapshots into a temporary table.
    let mut rows = sqlx::query(
        "SELECT j.id,j.chat,j.text,j.snapshot FROM jobs j JOIN chats c ON c.id=j.chat
        WHERE c.owner=? AND j.state!='queued' ORDER BY j.seq DESC",
    )
    .bind(actor.user)
    .fetch(&app.db);
    while let Some(row) = rows.try_next().await? {
        let chat = row.get::<&str, _>("chat");
        if found.contains(chat) {
            continue;
        }
        let job = row.get::<&str, _>("id");
        let hit = if let Some(text) = excerpt(row.get("text"), &query) {
            Some((job.to_owned(), text))
        } else if let Some(raw) = row.get::<Option<&str>, _>("snapshot") {
            let snapshot = read_json(raw)?;
            let mut messages = vec![];
            transcript(&mut messages, job, &snapshot);
            messages
                .iter()
                .rev()
                .filter(|m| m["role"] == "assistant")
                .find_map(|m| {
                    Some((
                        m["id"].as_str()?.to_owned(),
                        excerpt(m["text"].as_str()?, &query)?,
                    ))
                })
        } else {
            None
        };
        if let Some((id, text)) = hit {
            found.insert(chat.to_owned());
            hits.push(json!({"chatId":chat,"messageId":id,"excerpt":text}));
            if hits.len() == 50 {
                break;
            }
        }
    }
    Ok(Json(json!({"hits":hits})))
}
