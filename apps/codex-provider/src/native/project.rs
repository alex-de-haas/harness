//! Projection of one turn's v2 notifications. The turn/completed snapshot is
//! never replayed into the timeline: its items have already been streamed.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[path = "agents.rs"]
mod agents;
#[path = "images.rs"]
mod images;
#[path = "tools.rs"]
mod tools;

#[derive(Default)]
pub(super) struct Projection {
    started: HashSet<String>,
    file_started: HashMap<String, std::time::Instant>,
    done: HashSet<String>,
    pub agents: agents::Agents,
    images: images::Images,
}

fn identifier(prefix: &str, id: &str) -> String {
    format!("{prefix}_{:x}", Sha256::digest(id))
}

fn event(kind: &str, data: Value) -> Value {
    json!({"type":kind,"data":data,"source":{"agentId":"root"}})
}

#[test]
fn file_duration_requires_a_start_notification() {
    let mut projection = Projection::default();
    let home = std::path::Path::new(".");
    let mut params =
        json!({"item":{"id":"a","type":"fileChange","status":"completed","changes":[]}});
    projection.observe("item/started", &params, home);
    let timed = projection.observe("item/completed", &params, home);
    assert!(timed[0]["data"]["durationMs"].is_u64());
    params["item"]["id"] = json!("b");
    let untimed = projection.observe("item/completed", &params, home);
    assert!(untimed[1]["data"]["durationMs"].is_null());
}

fn question(params: &Value) -> Option<Value> {
    let item = &params["item"];
    if item["delivery"] != "async" {
        return None;
    }
    let questions = item["questions"].as_array()?;
    if !(1..=4).contains(&questions.len()) || item["questions"].to_string().len() > 65_536 {
        return None;
    }
    let mut items = Vec::new();
    for (index, q) in questions.iter().enumerate() {
        let title = q["title"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 4000)?;
        if q["isSecret"] == true {
            return None;
        }
        let mut options = vec![];
        if !q["options"].is_null() {
            for option in q["options"].as_array()? {
                let label = option
                    .as_str()
                    .filter(|s| !s.trim().is_empty() && s.len() <= 500)?;
                if options.len() == 8 {
                    return None;
                }
                options.push(json!({"label":label,"description":""}));
            }
        }
        items.push(
            json!({"id":format!("q{}",index+1),"header":"","question":title,
            "isOther":true,"options":options}),
        );
    }
    Some(event(
        "request",
        json!({
            "method":"item/tool/requestUserInputAsync","id":format!("async:{}",item["id"].as_str()?),
            "params":{"threadId":params["threadId"],"turnId":params["turnId"],"itemId":item["id"],
                "isBlocking":false,"questions":items}
        }),
    ))
}

fn usage(usage: &Value) -> Vec<Value> {
    let last = &usage["last"];
    let Some(used) = last["totalTokens"].as_u64() else {
        return vec![];
    };
    let max = usage["modelContextWindow"].as_u64().filter(|n| *n > 0);
    let at = OffsetDateTime::now_utc().format(&Rfc3339).ok();
    vec![
        event("usage.updated", json!({"usage":last})),
        event(
            "context.updated",
            json!({"usage":{
                "usedTokens":used,"maxTokens":max,"estimated":true,"observedAt":at
            }}),
        ),
    ]
}

impl Projection {
    fn start_message(&mut self, id: &str, events: &mut Vec<Value>) {
        if self.started.insert(id.to_owned()) {
            events.push(event(
                "message.started",
                json!({"messageId":identifier("m",id),
                "role":"assistant","text":""}),
            ));
        }
    }

    pub fn observe(&mut self, method: &str, params: &Value, home: &std::path::Path) -> Vec<Value> {
        let mut events = vec![];
        match method {
            "thread/tokenUsage/updated" => return usage(&params["tokenUsage"]),
            "thread/compacted" => return vec![event("context.updated", json!({"usage":null}))],
            "item/agentMessage/delta" => {
                if let (Some(id), Some(text)) =
                    (params["itemId"].as_str(), params["delta"].as_str())
                    && !self.done.contains(id)
                    && !text.is_empty()
                {
                    self.start_message(id, &mut events);
                    events.push(event(
                        "message.delta",
                        json!({"messageId":identifier("m",id),"text":text}),
                    ));
                }
                return events;
            }
            "item/started" | "item/completed" => {}
            _ => return events,
        }
        let item = &params["item"];
        let Some(id) = item["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 512)
        else {
            return events;
        };
        let completed = method == "item/completed";
        if self.done.contains(id) {
            return events;
        }
        if completed {
            self.done.insert(id.to_owned());
        }
        match item["type"].as_str().unwrap_or_default() {
            "agentMessage" => {
                if completed && let Some(request) = question(params) {
                    if self.started.contains(id) {
                        events.push(event(
                            "message.completed",
                            json!({"messageId":identifier("m",id),
                            "role":"assistant","text":""}),
                        ));
                    }
                    events.push(request);
                } else if item["delivery"] != "async" || completed {
                    self.start_message(id, &mut events);
                    if completed && let Some(text) = item["text"].as_str() {
                        events.push(event(
                            "message.completed",
                            json!({"messageId":identifier("m",id),
                            "role":"assistant","text":text}),
                        ));
                    }
                }
            }
            "imageGeneration" => {
                events.extend(self.images.observe(
                    id,
                    item,
                    completed,
                    home,
                    params["threadId"].as_str().unwrap_or_default(),
                ));
            }
            "contextCompaction" if completed => {
                events.push(event("context.updated", json!({"usage":null})));
            }
            "subAgentActivity" => events.extend(self.agents.activity(item)),
            name if tools::recognized(name) => {
                let call_id = identifier("t", id);
                if self.started.insert(id.to_owned()) {
                    if name == "fileChange" && !completed {
                        self.file_started
                            .insert(id.to_owned(), std::time::Instant::now());
                    }
                    events.push(tools::start(item, &call_id));
                }
                if completed {
                    let mut end = tools::end(item, &call_id);
                    if let Some(start) = self.file_started.remove(id)
                        && end["data"]["durationMs"].is_null()
                    {
                        end["data"]["durationMs"] = json!(start.elapsed().as_millis());
                    }
                    events.push(end);
                    if name == "collabAgentToolCall" && item["senderThreadId"] == params["threadId"]
                    {
                        events.extend(self.agents.observe(item, &call_id));
                    }
                }
            }
            _ => {}
        }
        events
    }

    pub fn finish(self, status: &str) -> Vec<Value> {
        self.images.finish(status)
    }
}
