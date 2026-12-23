//! Agent v2 snapshots split messages and tools into separate arrays, and may
//! evict earlier entries. Use one journal pass up to their common watermark.
//! State, approvals and run ownership always come from the snapshot itself.
use super::*;
use std::collections::HashMap;

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_FRAME: usize = 2 * 1024 * 1024;
const MAX_EVENTS: u64 = 8192;

pub(super) fn number(v: &Value) -> Option<u64> {
    v.as_str()?.parse().ok()
}

pub async fn restore(
    agent: &hosty_app::Agent,
    job: &str,
    old: &Value,
    next: &mut Value,
) -> Result<()> {
    restore_from(agent, job, old, next, &[]).await
}

pub async fn restore_from(
    agent: &hosty_app::Agent,
    job: &str,
    old: &Value,
    next: &mut Value,
    buffered: &[Arc<Value>],
) -> Result<()> {
    if !old.is_null()
        && (old["generation"] != next["generation"]
            || number(&next["lastSequence"]) < number(&old["lastSequence"])
            || number(&next["revision"]) < number(&old["revision"]))
    {
        return Err(Problem(
            StatusCode::BAD_GATEWAY,
            "Запуск изменился. Ожидаем подтверждения провайдера.",
        ));
    }
    // Agent v2 timestamps the snapshot, not each message. Retain the first
    // observation of a new run instead of displaying the last poll as its
    // start. Never date a historical transcript with the time of a replay.
    let first = if old.is_null() {
        next["observedAt"].as_str().map(str::to_owned)
    } else {
        old["firstObservedAt"].as_str().map(str::to_owned)
    };
    if let Some(fields) = next.as_object_mut() {
        fields.remove("firstObservedAt");
        if let Some(first) = first {
            fields.insert("firstObservedAt".into(), Value::String(first));
        }
    }
    let missing_messages = next["coverage"]["messages"] == "truncated";
    let missing_tools = next["coverage"]["tools"] == "truncated";
    let mut order = timeline::Order::previous(old);
    if !missing_messages && !missing_tools {
        // A complete snapshot can still contain separate, interleaved
        // arrays. Read only on new blocks, never on every text update.
        if order.needs_events(next) {
            let retry = old["timelineRetryAt"].as_i64().unwrap_or_default();
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            if retry > now && next["stopConfirmed"] != true {
                next["timelineRetryAt"] = json!(retry);
            } else {
                let from = if order.needs_events(old) {
                    &Value::Null
                } else {
                    old
                };
                if let Ok(Some(events)) = tokio::time::timeout(
                    Duration::from_secs(2),
                    read(agent, job, from, next, buffered),
                )
                .await
                {
                    for event in events {
                        order.note(&event);
                    }
                }
                if order.needs_events(next) {
                    next["timelineRetryAt"] = json!(now + 10);
                }
            }
        }
        order.store(next);
        return Ok(());
    }
    let legacy_gap = old["historyPartial"].is_null()
        && (old["coverage"]["messages"] == "truncated" || old["coverage"]["tools"] == "truncated");
    let mut partial = old["historyPartial"] == true || legacy_gap;
    let mut repairs = old["replayAttempts"].as_u64().unwrap_or_default();
    let mut messages = Blocks::new(old, "messages");
    let mut tools = Blocks::new(old, "tools");
    // Once a gap was recorded, starting from the newest checkpoint would
    // silently skip it forever. Attempt a full rebuild, without
    // concatenating the recovered deltas with the old materialized text.
    let repair = partial && repairs < 2;
    if repair || old["lastSequence"] != next["lastSequence"] {
        let from = if repair {
            repairs += 1;
            &Value::Null
        } else {
            old
        };
        let mut batch = tokio::time::timeout(
            Duration::from_secs(3),
            read(agent, job, from, next, buffered),
        )
        .await;
        let mut rebuilt = repair;
        if !matches!(batch, Ok(Some(_))) && repair && old["lastSequence"] != next["lastSequence"] {
            // The start may have expired or exceeded the replay budget.
            // Preserve the known prefix and recover the new events before
            // advancing the checkpoint, keeping the previous gap visible.
            rebuilt = false;
            batch = tokio::time::timeout(
                Duration::from_secs(3),
                read(agent, job, old, next, buffered),
            )
            .await;
        } else if !matches!(batch, Ok(Some(_))) && next["stopConfirmed"] == true {
            // A terminal snapshot won't be polled again.
            batch = tokio::time::timeout(
                Duration::from_secs(3),
                read(agent, job, from, next, buffered),
            )
            .await;
        }
        if let Ok(Some(events)) = batch {
            if rebuilt {
                order = timeline::Order::default();
                messages = Blocks::default();
                tools = Blocks::default();
                partial = false;
            }
            for event in events {
                order.note(&event);
                let kind = event["type"].as_str().unwrap_or_default();
                if missing_messages && kind.starts_with("message.") {
                    messages.event(&event, "messageId", kind);
                } else if missing_tools && kind.starts_with("tool.") {
                    tools.event(&event, "toolCallId", kind);
                }
            }
        } else {
            partial = true
        }
    }
    if missing_messages {
        partial |= messages.finish(next, "messages");
    }
    if missing_tools {
        partial |= tools.finish(next, "tools");
    }
    next["historyPartial"] = json!(partial);
    next["replayAttempts"] = json!(if partial { repairs } else { 0 });
    order.store(next);
    Ok(())
}

fn transcript(event: &Value) -> bool {
    timeline::output_event(event).is_some()
        || event["type"]
            .as_str()
            .is_some_and(|s| s.starts_with("message.") || s.starts_with("tool."))
}

async fn read(
    agent: &hosty_app::Agent,
    job: &str,
    old: &Value,
    next: &Value,
    buffered: &[Arc<Value>],
) -> Option<Vec<Value>> {
    // walk already verified the entire contiguous prefix for this job and
    // generation. Never join a partial interval to a second journal read.
    let after = if old.is_null() {
        0
    } else {
        number(&old["lastSequence"])?
    };
    let end = number(&next["lastSequence"])?;
    if let Some(first) = buffered.first()
        && first["runId"] == job
        && first["generation"] == next["generation"]
        && let Some(base) = number(&first["sequence"])?.checked_sub(1)
        && base <= after
        && after < end
        && end - base <= buffered.len() as u64
    {
        return Some(
            buffered[(after - base) as usize..(end - base) as usize]
                .iter()
                .filter(|event| transcript(event))
                .map(|event| (**event).clone())
                .collect(),
        );
    }
    let mut events = vec![];
    walk(
        agent,
        job,
        old,
        &next["generation"],
        Some(end),
        |event: Value| {
            if transcript(&event) {
                events.push(event);
            }
            std::future::ready(true)
        },
    )
    .await?;
    Some(events)
}

pub(super) async fn walk<F: Future<Output = bool> + Send>(
    agent: &hosty_app::Agent,
    job: &str,
    old: &Value,
    generation: &Value,
    end: Option<u64>,
    mut on_event: impl FnMut(Value) -> F,
) -> Option<()> {
    let mut position = if old.is_null() {
        0
    } else {
        number(&old["lastSequence"])?
    };
    if let Some(end) = end
        && (end.checked_sub(position)? > MAX_EVENTS || position >= end)
    {
        return None;
    }
    let start = position;
    let mut response = agent.events(job, old["cursor"].as_str()).await.ok()?;
    let mut bytes = 0;
    let mut line = Vec::new();
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        bytes += chunk.len();
        if bytes > MAX_BYTES {
            return None;
        }
        for b in chunk {
            if b != b'\n' {
                if line.len() >= MAX_FRAME {
                    return None;
                }
                line.push(b);
                continue;
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(payload) = line.strip_prefix(b"data:") {
                data.extend_from_slice(payload);
                data.push(b'\n');
                if data.len() > MAX_FRAME {
                    return None;
                }
            } else if line.is_empty() && !data.is_empty() {
                let event: Value = serde_json::from_slice(&data).ok()?;
                data.clear();
                if event["schemaVersion"] != "agent-event.1"
                    || !event["source"]["agentId"].is_string()
                    || event["runId"] != job
                    || event["generation"] != *generation
                    || number(&event["sequence"])? != position.checked_add(1)?
                    || position - start >= MAX_EVENTS
                {
                    return None;
                }
                position += 1;
                if !on_event(event).await || Some(position) == end {
                    return Some(());
                }
            }
            line.clear();
        }
    }
    None
}

#[derive(Default)]
pub(super) struct Blocks {
    items: Vec<Value>,
    indices: HashMap<String, usize>,
}

impl Blocks {
    pub(super) fn new(snapshot: &Value, key: &str) -> Self {
        let mut blocks = Self::default();
        for entry in snapshot[key].as_array().into_iter().flatten() {
            if let Some(id) = entry["id"].as_str() {
                let slot = blocks.slot(id);
                *slot = entry.clone();
                if key == "tools" {
                    slot["retainedSummary"] = json!(true);
                }
            }
        }
        blocks
    }
    pub(super) fn slot(&mut self, id: &str) -> &mut Value {
        let index = self.indices.entry(id.to_owned()).or_insert_with(|| {
            self.items.push(json!({"id":id}));
            self.items.len() - 1
        });
        &mut self.items[*index]
    }
    pub(super) fn event(&mut self, e: &Value, id_key: &str, kind: &str) {
        let data = &e["data"];
        let Some(id) = data[id_key].as_str() else {
            return;
        };
        let item = self.slot(id);
        item["source"] = e["source"].clone();
        if id_key == "messageId" {
            if matches!(data["role"].as_str(), Some("assistant" | "system")) {
                item["role"] = data["role"].clone();
            } else if item["role"].is_null() {
                item["role"] = json!("assistant");
            }
            item["state"] = json!(if kind == "message.completed" {
                "complete"
            } else {
                "streaming"
            });
            if let Some(text) = data["text"].as_str() {
                if kind == "message.delta"
                    && let Value::String(previous) = &mut item["text"]
                {
                    previous.push_str(text);
                    return;
                }
                item["text"] = json!(text);
            }
        } else {
            item["retainedSummary"] = json!(false);
            // A tool.output frame can be just the last delta. Only a
            // completed payload can establish a size or replace a preview.
            if kind == "tool.output" {
                if item["output"].is_null() && data["output"].is_string() {
                    item["output"] = data["output"].clone();
                    item["truncated"] = json!(true);
                }
                return;
            }
            if data["output"].is_string() {
                item["truncated"] = json!(data["truncated"] == true);
                item["outputMetrics"] = data["outputMetrics"].clone();
            }
            for key in [
                "name",
                "state",
                "input",
                "inputPreview",
                "inputMetrics",
                "output",
                "command",
                "durationMs",
                "fileChanges",
                "toolSource",
                "transfer",
                "modelBytes",
                "responseTruncated",
            ] {
                if let Some(v) = data.get(key) {
                    item[key] = v.clone();
                }
            }
        }
    }
    fn finish(mut self, next: &mut Value, key: &str) -> bool {
        for current in next[key].as_array().into_iter().flatten() {
            let Some(id) = current["id"].as_str() else {
                continue;
            };
            let previous = self.slot(id);
            if key == "tools" {
                previous["retainedSummary"] = json!(false);
            }
            if let (Some(a), Some(b)) = (previous.as_object_mut(), current.as_object()) {
                // Older providers could deliver the complete result in the
                // journal and only a prefix in the snapshot. Keep the matching
                // text and metadata together, including the truncation flag.
                let keep_result = key == "tools"
                    && a.contains_key("output")
                    && !b.contains_key("outputMetrics")
                    && (a.get("outputMetrics").is_some_and(Value::is_object)
                        || (a.get("truncated") != Some(&Value::Bool(true))
                            && a.get("output")
                                .and_then(Value::as_str)
                                .zip(b.get("output").and_then(Value::as_str))
                                .is_some_and(|(result, prefix)| {
                                    result.len() > prefix.len() && result.starts_with(prefix)
                                })));
                if key == "tools" && !keep_result && b.contains_key("output") {
                    a.remove("truncated");
                    a.remove("outputMetrics");
                }
                for (field, new) in b {
                    if keep_result && matches!(field.as_str(), "output" | "truncated") {
                        continue;
                    }
                    // Streaming snapshots can contain just a clipped prefix.
                    if field == "text"
                        && a.get(field).and_then(Value::as_str).is_some_and(|s| {
                            new.as_str()
                                .is_some_and(|t| s.len() > t.len() && s.starts_with(t))
                        })
                    {
                        continue;
                    }
                    a.insert(field.clone(), new.clone());
                }
            }
        }
        let mut budget = MAX_BYTES;
        let mut cut = 0;
        for (i, item) in self.items.iter().enumerate().rev() {
            let size = item.to_string().len();
            if size > budget || self.items.len() - i > 4096 {
                cut = i + 1;
                break;
            }
            budget -= size;
        }
        self.items.drain(..cut);
        next[key] = Value::Array(self.items);
        cut > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replay(data: Value, snapshot: Value) -> Value {
        let mut blocks = Blocks::default();
        let mut next = json!({"tools":[snapshot]});
        for (kind, body) in [
            (
                "tool.started",
                json!({"toolCallId":"a","inputPreview":"headtail","inputMetrics":{"headBytes":4}}),
            ),
            ("tool.output", json!({"toolCallId":"a","output":"delta"})),
            ("tool.completed", data),
        ] {
            blocks.event(&json!({"data":body}), "toolCallId", kind);
        }
        blocks.finish(&mut next, "tools");
        next["tools"][0].take()
    }

    #[test]
    fn tool_previews_and_their_measurements_stay_together() {
        let prefix = json!({"id":"a","output":"abc","truncated":true});
        let result = replay(json!({"toolCallId":"a"}), prefix.clone());
        assert_eq!(result["output"], "abc");
        assert_eq!(result["truncated"], true);
        assert_eq!(result["inputMetrics"]["headBytes"], 4);
        assert_eq!(result["inputPreview"], "headtail");
        let result = replay(json!({"toolCallId":"a","output":"abcdef"}), prefix.clone());
        assert_eq!(result["output"], "abcdef");
        assert_ne!(result["truncated"], true);
        let result = replay(
            json!({"toolCallId":"a","output":"abcf","outputMetrics":{"headBytes":3},"truncated":true}),
            prefix,
        );
        assert_eq!(result["output"], "abcf");
        assert_eq!(result["outputMetrics"]["headBytes"], 3);
        assert_eq!(result["truncated"], true);
    }
}
