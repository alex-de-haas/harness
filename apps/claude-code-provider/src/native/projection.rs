//! Keep a single timeline identity for a streamed text block and its final
//! assistant block. The top-level result is a receipt, not another message.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Default)]
pub(super) struct Projection {
    active: Option<(String, String)>,
    message: String,
    index: u64,
    completed: HashSet<String>,
    tools: HashMap<String, Value>,
    agents: HashMap<String, Value>,
    context: Option<u64>,
}

fn key(prefix: &str, id: &str) -> String {
    format!("{prefix}_{:x}", Sha256::digest(id.as_bytes()))
}

fn aggregate(content: &Value) -> String {
    match content {
        Value::Array(items) => items
            .iter()
            .filter_map(|v| v["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::String(s) => s.clone(),
        _ => String::new(),
    }
}

fn clipped(text: &str) -> (String, Value) {
    let mut m = json!({"bytes":text.len(),"tokens":text.len().div_ceil(4),"tokenSource":"estimated",
        "sha256":format!("{:x}",Sha256::digest(text))});
    if text.len() <= 8192 {
        return (text.to_owned(), m);
    }
    let a = text.floor_char_boundary(6144);
    let b = text.ceil_char_boundary(text.len() - 2048);
    m["headBytes"] = json!(a);
    (format!("{}{}", &text[..a], &text[b..]), m)
}

fn retain(agent: &mut Value, field: &str, s: &str) {
    let end = s.floor_char_boundary(65_536.min(s.len()));
    agent[field] = json!(&s[..end]);
    agent[format!("{field}Truncated")] = json!(end != s.len());
}

fn update(agent: &Value) -> Value {
    json!({"type":"agent.updated","source":{"agentId":agent["agentId"],"parentAgentId":"root",
        "parentToolCallId":agent["parentToolCallId"]},"data":{"agent":agent}})
}

fn token_usage(u: &Value) -> Value {
    let number = |field: &str| u[field].as_u64().unwrap_or_default();
    let cached = number("cache_read_input_tokens");
    let prompt = number("input_tokens")
        .saturating_add(number("cache_creation_input_tokens"))
        .saturating_add(cached);
    let output = number("output_tokens");
    json!({"inputTokens":prompt,"cachedInputTokens":cached,"outputTokens":output,"totalTokens":prompt.saturating_add(output)})
}

impl Projection {
    fn start(&mut self, out: &mut Vec<Value>) {
        let key = key("m", &format!("{}:{}", self.message, self.index));
        if self.active.is_none() && !self.completed.contains(&key) {
            out.push(event(
                "message.started",
                json!({"messageId":key,"role":"assistant","text":""}),
            ));
            self.active = Some((key, String::new()));
        }
    }
    fn finish(&mut self, out: &mut Vec<Value>, final_text: Option<&str>) {
        if let Some((id, draft)) = self.active.take() {
            let content = final_text.unwrap_or(&draft);
            self.completed.insert(id.clone());
            out.push(event(
                "message.completed",
                json!({"messageId":id,"role":"assistant","text":content}),
            ));
        }
    }
    fn tool_start(&mut self, block: &Value, out: &mut Vec<Value>) {
        let Some(id) = block["id"].as_str() else {
            return;
        };
        if self.tools.contains_key(id) {
            return;
        }
        let name = block["name"].as_str().unwrap_or("Tool");
        let call = key("t", id);
        let (preview, metrics) = clipped(&block["input"].to_string());
        let mut data =
            json!({"toolCallId":call,"name":name,"inputMetrics":metrics,"state":"running"});
        if metrics["headBytes"].is_number() {
            data["input"] = json!({"truncated":true});
            data["inputPreview"] = json!(preview);
        } else {
            data["input"] = block["input"].clone();
        }
        self.tools.insert(id.into(), json!(name));
        out.push(event("tool.started", data));
        if matches!(name, "Task" | "Agent") && self.agents.len() < 128 {
            let input = &block["input"];
            let mut agent = json!({"agentId":key("a",id),"parentAgentId":"root","parentToolCallId":call,
                "displayName":input["description"].as_str().unwrap_or("Claude").chars().take(128).collect::<String>(),
                "state":"running","stopConfirmed":false});
            if let Some(prompt) = input["prompt"].as_str() {
                retain(&mut agent, "prompt", prompt);
            }
            out.push(update(&agent));
            self.agents.insert(id.to_owned(), agent);
        }
    }
    fn tool_result(&mut self, block: &Value, out: &mut Vec<Value>) {
        let Some(id) = block["tool_use_id"].as_str() else {
            return;
        };
        let Some(name) = self.tools.remove(id) else {
            return;
        };
        let failed = block["is_error"] == true;
        let content = aggregate(&block["content"]);
        let (preview, metrics) = clipped(&content);
        out.push(event("tool.completed",json!({
            "toolCallId":key("t",id),"name":name,"state":if failed{"failed"}else{"completed"},
            "output":preview,"outputMetrics":metrics,"truncated":metrics["headBytes"].is_number()
        })));
        if let Some(agent) = self.agents.get_mut(id) {
            agent["state"] = json!(if failed { "failed" } else { "succeeded" });
            if !content.is_empty() {
                retain(agent, "response", &content);
            }
            out.push(update(agent));
        }
    }
    fn stream(&mut self, e: &Value, out: &mut Vec<Value>) {
        match e["type"].as_str() {
            Some("message_start") => {
                self.finish(out, None);
                self.message = e["message"]["id"].as_str().unwrap_or_default().into();
                self.context = token_usage(&e["message"]["usage"])["totalTokens"].as_u64();
            }
            Some("content_block_start") => {
                self.finish(out, None);
                self.index = e["index"].as_u64().unwrap_or(0);
            }
            Some("content_block_delta") if e["delta"]["type"] == "text_delta" => {
                let Some(t) = e["delta"]["text"].as_str().filter(|t| !t.is_empty()) else {
                    return;
                };
                self.index = e["index"].as_u64().unwrap_or(self.index);
                self.start(out);
                if let Some((id, draft)) = &mut self.active {
                    draft.push_str(t);
                    out.push(event("message.delta", json!({"messageId":id,"text":t})));
                }
            }
            Some("message_stop") => self.finish(out, None),
            _ => {}
        }
    }
    pub fn observe(&mut self, msg: &Value) -> Vec<Value> {
        let mut out = Vec::new();
        if let Some(parent) = msg["parent_tool_use_id"].as_str() {
            if msg["type"] == "assistant"
                && let Some(agent) = self.agents.get_mut(parent)
            {
                let text = aggregate(&msg["message"]["content"]);
                if !text.is_empty() {
                    retain(agent, "response", &text);
                    out.push(update(agent));
                }
            }
            return out;
        }
        match msg["type"].as_str() {
            Some("stream_event") => self.stream(&msg["event"], &mut out),
            Some("assistant") if msg["error"].is_null() => {
                let message = &msg["message"];
                let mid = message["id"]
                    .as_str()
                    .or_else(|| msg["uuid"].as_str())
                    .unwrap_or_default();
                if self.message != mid {
                    self.finish(&mut out, None);
                    self.message = mid.to_owned();
                    self.index = 0;
                }
                for (i, block) in array(&message["content"]).iter().enumerate() {
                    self.index = i as u64;
                    match block["type"].as_str() {
                        Some("text") => {
                            if let Some(t) = block["text"].as_str().filter(|t| !t.is_empty()) {
                                // A final frame can replay earlier blocks while the last
                                // streamed text is still active. Never close it with a sibling's text.
                                let id = key("m", &format!("{}:{}", self.message, self.index));
                                if self.completed.contains(&id) {
                                    continue;
                                }
                                if self
                                    .active
                                    .as_ref()
                                    .is_some_and(|(active, _)| active != &id)
                                {
                                    self.finish(&mut out, None);
                                }
                                self.start(&mut out);
                                self.finish(&mut out, Some(t));
                            }
                        }
                        Some("tool_use") => self.tool_start(block, &mut out),
                        _ => {}
                    }
                }
            }
            Some("user") => {
                for block in array(&msg["message"]["content"]) {
                    if block["type"] == "tool_result" {
                        self.tool_result(block, &mut out);
                    }
                }
            }
            Some("result") => {
                self.finish(&mut out, None);
                if self.completed.is_empty()
                    && msg["subtype"] == "success"
                    && msg["is_error"] != true
                    && let Some(answer) = msg["result"].as_str().filter(|s| !s.is_empty())
                {
                    self.message = "final".to_owned();
                    self.start(&mut out);
                    self.finish(&mut out, Some(answer));
                }
                if msg["usage"].is_object() {
                    out.push(event(
                        "usage.updated",
                        json!({"usage":token_usage(&msg["usage"])}),
                    ));
                }
                if let Some(used) = self.context.filter(|&n| n > 0) {
                    let max = msg["modelUsage"].as_object().and_then(|entries| {
                        entries
                            .values()
                            .filter_map(|m| m["contextWindow"].as_u64())
                            .max()
                    });
                    let at = OffsetDateTime::now_utc().format(&Rfc3339).ok();
                    out.push(event("context.updated",json!({"usage":{"usedTokens":used,"maxTokens":max,"estimated":true,"observedAt":at}})));
                }
            }
            _ => {}
        }
        out
    }
}
