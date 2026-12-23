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
    request: Option<(String, Value, Value)>,
    seen: HashSet<String>,
    streamed_usage: Value,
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
    let mut usage = json!({});
    let read = u["cache_read_input_tokens"].as_u64();
    let write = u["cache_creation_input_tokens"].as_u64();
    let input = u["input_tokens"]
        .as_u64()
        .and_then(|n| n.checked_add(read.unwrap_or_default()))
        .and_then(|n| n.checked_add(write.unwrap_or_default()));
    let output = u["output_tokens"].as_u64();
    for (field, value) in [
        ("inputTokens", input),
        ("outputTokens", output),
        ("cachedInputTokens", read),
        ("cacheWriteInputTokens", write),
        (
            "totalTokens",
            input.zip(output).and_then(|(i, o)| i.checked_add(o)),
        ),
    ] {
        if let Some(n) = value {
            usage[field] = json!(n);
        }
    }
    for (name, value, unit) in [
        (
            "cache5m",
            &u["cache_creation"]["ephemeral_5m_input_tokens"],
            "tokens",
        ),
        (
            "cache1h",
            &u["cache_creation"]["ephemeral_1h_input_tokens"],
            "tokens",
        ),
        (
            "webSearch",
            &u["server_tool_use"]["web_search_requests"],
            "count",
        ),
        (
            "webFetch",
            &u["server_tool_use"]["web_fetch_requests"],
            "count",
        ),
    ] {
        if let Some(n) = value.as_u64() {
            usage["extra"][name] = json!({"value":n,"unit":unit,"source":"reported"});
        }
    }
    if input.is_none() || output.is_none() {
        usage["partial"] = json!(true);
    }
    usage
}

fn result_usage(msg: &Value) -> Value {
    let mut usage = token_usage(&msg["usage"]);
    if let Some(cost) = msg["total_cost_usd"].as_f64().filter(|n| *n >= 0.0) {
        usage["costUsd"] = json!(cost);
    }
    if let Some(ms) = msg["duration_api_ms"].as_u64() {
        usage["durationMs"] = json!(ms);
    }
    let models: Vec<_> = msg["modelUsage"].as_object().into_iter().flatten()
        .filter(|(name,_)| name.len() <= 160).take(32).map(|(model,row)| {
            let mut item = token_usage(&json!({"input_tokens":row["inputTokens"],
                "output_tokens":row["outputTokens"],"cache_read_input_tokens":row["cacheReadInputTokens"],
                "cache_creation_input_tokens":row["cacheCreationInputTokens"]}));
            item["model"] = json!(model);
            for (k,key) in [("costUSD","costUsd"),("contextWindow","contextWindow"),
                ("webSearchRequests","webSearchRequests"),("maxOutputTokens","maxOutputTokens")] {
                if row[k].as_f64().is_some_and(|v| v >= 0.0) { item[key] = row[k].clone(); }
            }
            item
        }).collect();
    if !models.is_empty() {
        for key in [
            "inputTokens",
            "cachedInputTokens",
            "cacheWriteInputTokens",
            "outputTokens",
            "totalTokens",
        ] {
            if usage[key].is_null()
                && let Some(n) = models
                    .iter()
                    .try_fold(0_u64, |sum, m| sum.checked_add(m[key].as_u64()?))
            {
                usage[key] = json!(n);
            }
        }
        usage["models"] = json!(models);
    }
    usage
}

#[test]
fn model_splits_and_cache_are_not_added_twice() {
    let u = result_usage(
        &json!({"usage":{"input_tokens":5,"cache_creation_input_tokens":4,
        "cache_read_input_tokens":10,"output_tokens":1},"total_cost_usd":0.1,
        "modelUsage":{"m":{"inputTokens":5,"cacheReadInputTokens":10,"cacheCreationInputTokens":4,"outputTokens":1}}}),
    );
    assert_eq!(u["totalTokens"], 20);
    assert_eq!(u["models"][0]["inputTokens"], 19);
    assert_eq!(u["costUsd"], 0.1);
    assert!(token_usage(&json!({}))["cachedInputTokens"].is_null());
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
                self.request = (!self.message.is_empty()).then(|| {
                    (
                        self.message.clone(),
                        e["message"]["model"].clone(),
                        e["message"]["usage"].clone(),
                    )
                });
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
            Some("message_delta") => {
                if let Some((_, _, usage)) = &mut self.request
                    && (usage.is_object() || usage.is_null())
                    && let Some(fields) = e["usage"].as_object()
                {
                    for (k, v) in fields {
                        if v.is_u64() {
                            usage[k] = v.clone();
                        }
                    }
                }
            }
            Some("message_stop") => {
                self.finish(out, None);
                if let Some((id, model, raw)) = self.request.take()
                    && raw.is_object()
                    && self.seen.insert(id)
                {
                    let mut request = token_usage(&raw);
                    request["model"] = model;
                    request["index"] = json!(self.seen.len());
                    if self.streamed_usage.is_null() {
                        self.streamed_usage = json!({"partial":true});
                    }
                    for key in [
                        "inputTokens",
                        "outputTokens",
                        "totalTokens",
                        "cachedInputTokens",
                        "cacheWriteInputTokens",
                    ] {
                        if let Some(n) = request[key].as_u64()
                            && let Some(sum) = self.streamed_usage[key]
                                .as_u64()
                                .unwrap_or_default()
                                .checked_add(n)
                        {
                            self.streamed_usage[key] = json!(sum);
                        }
                    }
                    out.push(event(
                        "usage.updated",
                        json!({"usage":self.streamed_usage,"request":request}),
                    ));
                }
            }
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
                if msg["usage"].is_object()
                    || msg["modelUsage"].is_object()
                    || msg["total_cost_usd"].is_number()
                {
                    let mut usage = result_usage(msg);
                    // A terminal cost receipt may omit all token counters on interruption.
                    if usage["inputTokens"].is_null()
                        && usage["outputTokens"].is_null()
                        && let Some(partial) = self.streamed_usage.as_object()
                        && let Some(fields) = usage.as_object_mut()
                    {
                        for (key, value) in partial {
                            fields.entry(key).or_insert_with(|| value.clone());
                        }
                    }
                    out.push(event("usage.updated", json!({"usage":usage})));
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

#[test]
fn streamed_request_is_replaced_by_the_receipt() {
    let mut p = Projection::default();
    let mut out = vec![];
    for _ in 0..2 {
        p.stream(&json!({"type":"message_start","message":{"id":"a","model":"small","usage":{"input_tokens":8,"output_tokens":1}}}),&mut out);
        p.stream(
            &json!({"type":"message_delta","usage":{"output_tokens":3}}),
            &mut out,
        );
        p.stream(&json!({"type":"message_stop"}), &mut out);
    }
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["data"]["usage"]["totalTokens"], 11);
    assert_eq!(out[0]["data"]["request"]["model"], "small");
    let result = p.observe(&json!({"type":"result","usage":{"input_tokens":10,"output_tokens":4}}));
    assert_eq!(result[0]["data"]["usage"]["totalTokens"], 14);
}

#[test]
fn receipt_with_only_cost_keeps_partial_request_counts() {
    let mut p = Projection::default();
    let mut out = vec![];
    p.stream(
        &json!({"type":"message_start","message":{"id":"a","usage":{"input_tokens":8}}}),
        &mut out,
    );
    p.stream(
        &json!({"type":"message_delta","usage":{"output_tokens":3}}),
        &mut out,
    );
    p.stream(&json!({"type":"message_stop"}), &mut out);
    let result = p.observe(&json!({"type":"result","total_cost_usd":0.012}));
    let usage = &result[0]["data"]["usage"];
    assert_eq!(usage["totalTokens"], 11);
    assert_eq!(usage["partial"], true);
    assert_eq!(usage["costUsd"], 0.012);
}
