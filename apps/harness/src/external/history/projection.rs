//! Reuse the chat's transcript order, live-input anchors and final-message
//! reconciliation. Never publish provider state, commands or diagnostic text.
use super::*;
use crate::{api, providers::fingerprint, read_json, recovery, steering};
use sqlx::sqlite::SqliteRow;

pub(super) fn conversation(caller: &Caller, row: &SqliteRow) -> Result<Value> {
    let chat = row.get::<&str, _>("id");
    let native: Value = read_json(row.get("sessions"))?;
    let sessions: Vec<_> = native
        .as_array()
        .into_iter()
        .flatten()
        .map(|id| json!({"provider":caller.provider,"id":id}))
        .collect();
    Ok(json!({
        "ref":{"provider":caller.provider,"id":chat},
        "ownerUserId":caller.user,
        "revision":row.get::<i64,_>("revision").to_string(),
        "createdAt":row.get::<&str,_>("created"),"updatedAt":row.get::<&str,_>("updated"),
        "title":row.get::<&str,_>("title"),"nativeSessions":sessions,
        "capabilities":["history.read","history.search.text","history.tool-events","history.usage","history.attachments"]
    }))
}

struct Turn<'a> {
    job: &'a str,
    entries: Vec<Value>,
    base: Value,
    seq: i64,
}

impl Turn<'_> {
    fn push(&mut self, id: &str, actor: &str, data: Value) {
        let mut item = self.base.clone();
        item["ref"]["id"] = json!(id);
        item["actor"] = json!({"kind":actor});
        let sequence = i128::from(self.seq) * 1_000_000 + (self.entries.len() as i128 + 1);
        item["sequence"] = json!(sequence.to_string());
        item["data"] = data;
        self.entries.push(item);
    }

    fn tools(&mut self, key: &str, tool: &Value) {
        let call_id = format!("{}:call:{key}", self.job);
        let name = tool["text"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.encode_utf16().count() <= 256)
            .unwrap_or("tool");
        self.push(
            &call_id,
            "tool",
            json!({"kind":"tool_call","callId":call_id,"toolName":name,
            "input":null,"disclosure":"redacted"}),
        );
        let outcome = match tool["state"].as_str() {
            Some("failed") => "failed",
            Some("cancelled") => "cancelled",
            Some("succeeded" | "completed") => "completed",
            Some("running" | "pending") => return,
            _ => "unknown",
        };
        let mut result = json!({"kind":"tool_result","callId":call_id,"parts":[],"outcome":outcome,"disclosure":"redacted"});
        if let Some(duration) = tool["durationMs"].as_u64() {
            result["durationMs"] = json!(duration)
        }
        self.push(&format!("{}:result:{key}", self.job), "tool", result);
    }

    fn message(&mut self, id: &str, role: &str, text: &str, state: &str, mut parts: Vec<Value>) {
        let actor = if role == "assistant" { "agent" } else { role };
        let format = if role == "assistant" {
            "markdown"
        } else {
            "plain"
        };
        // Core's 256 KiB entry bound includes escaped Unicode and attachment metadata.
        // Split on scalar boundaries, preserving all text and the first part's file IDs.
        let mut start = 0;
        loop {
            let end = start + text[start..].floor_char_boundary(32_000);
            if start != end {
                parts.insert(
                    0,
                    json!({"type":"text","format":format,"text":&text[start..end]}),
                );
            }
            let key = if start == 0 {
                id.to_owned()
            } else {
                format!("{id}:part:{start}")
            };
            self.push(
                &key,
                actor,
                json!({"kind":"message","role":role,"state":state,"parts":parts}),
            );
            if end == text.len() {
                break;
            }
            parts.clear();
            start = end;
        }
    }

    fn native(&mut self, s: &Value) {
        for m in s["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| !recovery::root(m))
        {
            if let (Some(role @ ("assistant" | "system")), Some(text)) = (
                m["role"].as_str(),
                m["text"].as_str().filter(|s| !s.is_empty()),
            ) {
                let key = fingerprint(&json!([m["source"]["agentId"], m["id"]]));
                let state = match m["state"].as_str() {
                    Some("streaming") => "streaming",
                    Some("interrupted") => "interrupted",
                    _ => "complete",
                };
                let begin = self.entries.len();
                self.message(
                    &format!("{}:native:{key}", self.job),
                    role,
                    text,
                    state,
                    vec![],
                );
                for entry in &mut self.entries[begin..] {
                    if let Some(id) = m["source"]["agentId"].as_str().filter(|id| id.len() <= 256) {
                        entry["actor"]["id"] = json!(id);
                    }
                }
            }
        }
        for t in s["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| !recovery::root(m))
        {
            let key = fingerprint(&json!([t["source"]["agentId"], t["id"]]));
            self.tools(&key, &api::tool(self.job, t));
        }
    }
}

pub(super) fn entries(caller: &Caller, row: &SqliteRow) -> Result<Vec<Value>> {
    let job = row.get::<&str, _>("id");
    let chat = row.get::<&str, _>("chat");
    let state = row.get::<&str, _>("state");
    let s = row
        .get::<Option<&str>, _>("snapshot")
        .map(read_json)
        .transpose()?
        .unwrap_or(Value::Null);
    let mut turn = Turn {
        job,
        seq: row.get("seq"),
        entries: vec![],
        base: json!({
            "ref":{"conversation":{"provider":caller.provider,"id":chat}},
            "revision":row.get::<i64,_>("revision").to_string(),
            "run":{"provider":caller.provider,"id":job},
            "createdAt":row.get::<&str,_>("created"),"updatedAt":row.get::<&str,_>("updated")
        }),
    };
    let mut messages = vec![
        json!({"role":"user","id":job,"text":row.get::<&str,_>("text"),"failed":state=="failed"}),
    ];
    let mut outputs: Vec<Value> =
        serde_json::from_str(row.get("outputs")).map_err(|_| unavailable())?;
    for file in &mut outputs {
        *file = json!({"role":"output","id":format!("{job}:output:{}",file[0].as_str().ok_or_else(unavailable)?),"file":file});
    }
    api::transcript_with_outputs(&mut messages, job, &s, outputs);
    let applied: Vec<(String, String, Value)> =
        serde_json::from_str(row.get("applied")).map_err(|_| unavailable())?;
    steering::interleave(&mut messages, applied);
    let files: Vec<Value> = serde_json::from_str(row.get("inputs")).map_err(|_| unavailable())?;
    for m in messages {
        let id = m["id"].as_str().ok_or_else(unavailable)?;
        let key = fingerprint(&m["id"]);
        let text = m["text"].as_str().unwrap_or_default();
        let status = if m["failed"] == true || m["failed"] == 1 {
            "interrupted"
        } else if m["streaming"] == true {
            "streaming"
        } else {
            "complete"
        };
        match m["role"].as_str() {
            Some("user") if id == job => turn.message(
                job,
                "user",
                text,
                status,
                files.iter().map(part).collect::<Result<Vec<_>>>()?,
            ),
            Some("user") => {
                turn.message(&format!("{job}:live:{key}"), "user", text, status, vec![])
            }
            Some("output") => {
                turn.message(id, "assistant", "", "complete", vec![part(&m["file"])?])
            }
            Some("tool") => turn.tools(&key, &m),
            Some("native") => turn.native(&s),
            Some(role @ ("assistant" | "system")) => {
                turn.message(&format!("{job}:message:{key}"), role, text, status, vec![])
            }
            _ => {}
        }
    }
    let counts = &s["result"]["usage"];
    if counts.is_object() {
        let mut usage = json!({"kind":"usage","scope":"run","source":"provider","estimated":counts["estimated"]==true});
        for key in ["inputTokens", "outputTokens", "cachedInputTokens"] {
            if let Some(n) = counts[key].as_u64().filter(|n| *n <= 9_007_199_254_740_991) {
                usage[key] = json!(n);
            }
        }
        turn.push(&format!("{job}:usage"), "system", usage);
    }
    let state = if waiting_for_input(state, s["state"].as_str(), row.get("question_open")) {
        "waiting_for_input"
    } else {
        state
    };
    turn.push(
        &format!("{job}:state"),
        "system",
        json!({"kind":"run_state","state":state,"stopConfirmed":s["stopConfirmed"]==true}),
    );
    Ok(turn.entries)
}

fn part(file: &Value) -> Result<Value> {
    Ok(attachment(
        file[0].as_str().ok_or_else(unavailable)?,
        file[1].as_str().ok_or_else(unavailable)?,
        file[2].as_str().ok_or_else(unavailable)?,
        file[3].as_i64().ok_or_else(unavailable)?,
    ))
}
