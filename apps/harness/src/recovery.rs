//! Recovery never creates a second run. Keep the provider's control state
//! authoritative, including when a replay window is no longer available.
use super::*;
use auth::Actor;
use axum::{
    Extension,
    extract::{Path as Param, State},
};
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet};

mod feeds;
mod live;
mod replay;
pub(crate) mod timeline;
pub use feeds::{Checkpoint, Feeds};
pub use replay::{restore, restore_from};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/chats/{chat}/live/{job}", get(live::stream))
        .route("/api/chats/{chat}/runs/{job}/check", post(check))
        .route("/api/chats/{chat}/runs/{job}/agents/{agent}", get(detail))
}

pub fn uncertain(snapshot: &Value) -> bool {
    snapshot["state"] == "unknown"
        || snapshot["phase"] == "interrupted"
        || matches!(
            snapshot["freshness"].as_str(),
            Some("last_known" | "unavailable")
        )
}

async fn check(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param((chat, job)): Param<(String, String)>,
) -> Reply {
    // Wakes the single owner of this run. No retry path can skip the admission
    // check, invent a stop receipt, or let a queued follow-up overtake it.
    if sqlx::query("UPDATE jobs SET retry_at=unixepoch() WHERE chat=? AND id=? AND state IN ('starting','running','stopping')
        AND EXISTS(SELECT 1 FROM chats c WHERE c.id=jobs.chat AND c.owner=?)")
        .bind(&chat).bind(job).bind(a.user).execute(&app.db).await?.rows_affected()==0 {
        return Err(missing())
    }
    app.feeds.interrupt(&chat);
    app.wake.notify_one();
    ok()
}

pub fn root(item: &Value) -> bool {
    matches!(item["source"]["agentId"].as_str(), None | Some("root"))
}

fn native_position(turn: &[Value], job: &str, s: &Value, spawns: &BTreeSet<String>) -> usize {
    // A tools-only turn already has a reliable order. If there are also
    // parent messages, only the journal can interleave the two arrays.
    let mut messages = s["messages"].as_array().into_iter().flatten();
    if (s["timeline"].is_object() || !messages.clone().any(root))
        && let Some(index) = turn
            .iter()
            .position(|m| m["id"].as_str().is_some_and(|id| spawns.contains(id)))
    {
        return index + 1;
    }

    // Older providers can expose a child's messages without its spawn call.
    // The order within the messages array is still meaningful.
    if messages.any(|m| !root(m))
        && let Some(next) = messages.find(|m| {
            root(m)
                && matches!(m["role"].as_str(), Some("assistant" | "system"))
                && m["text"].as_str().is_some_and(|text| !text.is_empty())
        })
    {
        let id = format!("{job}:message:{}", next["id"]);
        if let Some(index) = turn.iter().position(|m| m["id"] == id) {
            return index;
        }
    }

    // A summary alone cannot date a spawn. Leave earlier progress in place
    // until the final reply (either a message or a separate result) arrives.
    if let Some(index) = turn.iter().rposition(|m| m["role"] == "assistant")
        && (s["result"]["text"].is_string()
            || s["result"]["messageId"].is_string()
            || s["state"] == "succeeded"
            || turn[index]["streaming"] == true)
    {
        return index;
    }
    turn.len()
}

pub fn add_agents(messages: &mut Vec<Value>, start: usize, job: &str, s: &Value) {
    // Older runs can have source-attributed messages without an agent.updated
    // event. Keep them out of the parent answer, including during handoff.
    let mut agents = BTreeMap::new();
    let mut spawns = BTreeSet::new();
    let mut note_spawn = |source: &Value| {
        if source["parentAgentId"] == "root" && source["parentToolCallId"].is_string() {
            spawns.insert(format!("{job}:tool:{}", source["parentToolCallId"]));
        }
    };
    for agent in s["agents"].as_array().into_iter().flatten() {
        if let Some(id) = agent["agentId"].as_str().filter(|id| *id != "root") {
            note_spawn(agent);
            agents.insert(id,json!({"id":id,"name":agent["displayName"],"parent":agent["parentAgentId"],"state":agent["state"]}));
        }
    }
    for item in ["tools", "messages"]
        .into_iter()
        .flat_map(|k| s[k].as_array().into_iter().flatten())
        .filter(|v| !root(v))
    {
        if let Some(id) = item["source"]["agentId"].as_str() {
            note_spawn(&item["source"]);
            agents.entry(id).or_insert_with(
                || json!({"id":id,"parent":item["source"]["parentAgentId"],"state":"unknown"}),
            );
        }
    }
    if !agents.is_empty() {
        let position = native_position(&messages[start..], job, s, &spawns);
        messages.insert(
            start + position,
            json!({"id":format!("{job}:native"),"job":job,"role":"native","text":"",
            "agents":agents.into_values().collect::<Vec<_>>()}),
        );
    }
    if s["historyPartial"] == true {
        messages.push(json!({"id":format!("{job}:partial"),"role":"system","text":"Провайдер вернул неполную историю. Показаны сохранённые сообщения и вызовы."}));
    }
}

async fn detail(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param((chat, job, agent)): Param<(String, String, String)>,
) -> Reply {
    if agent == "root" {
        return Err(missing());
    }
    let row = sqlx::query(
        "SELECT snapshot FROM jobs j JOIN chats c ON c.id=j.chat
        WHERE c.owner=? AND c.id=? AND j.id=? AND j.snapshot IS NOT NULL",
    )
    .bind(a.user)
    .bind(chat)
    .bind(job)
    .fetch_one(&app.db)
    .await?;
    let s = read_json(row.get("snapshot"))?;
    let data = s["agents"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|x| x["agentId"] == agent)
        .unwrap_or(&Value::Null);
    let slice = |kind: &str| {
        s[kind]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|x| x["source"]["agentId"] == agent)
    };
    let messages: Vec<_> = slice("messages")
        .filter(|m| matches!(m["role"].as_str(), Some("assistant" | "system")))
        .filter_map(|m| m["text"].as_str())
        .filter(|m| !m.is_empty())
        .collect();
    let tools: Vec<_> = slice("tools")
        .map(|t| json!({"name":t["name"],"state":t["state"],"durationMs":t["durationMs"]}))
        .collect();
    if data.is_null() && messages.is_empty() && tools.is_empty() {
        return Err(missing());
    }
    Ok(Json(
        json!({"messages":messages,"tools":tools,"prompt":data["prompt"],"response":data["response"],
        "truncated":data["promptTruncated"]==true||data["responseTruncated"]==true||s["historyPartial"]==true}),
    ))
}
