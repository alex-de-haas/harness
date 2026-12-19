//! A snapshot preserves the order within each array, but only the event
//! journal interleaves messages, tool calls and generated files.
use super::*;
use std::collections::BTreeMap;

fn items<'a>(s: &'a Value, field: &str) -> impl Iterator<Item = &'a Value> {
    s[field]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| root(v))
}

fn mixed(s: &Value) -> bool {
    let tools = items(s, "tools").next().is_some();
    let messages = items(s, "messages").next().is_some();
    (tools && messages) || ((tools || messages) && outputs::entries(s).next().is_some())
}

// Match the existing public message IDs. Output UUIDs are unquoted.
fn keys(s: &Value) -> impl Iterator<Item = String> + '_ {
    items(s, "messages")
        .map(|v| format!("message:{}", v["id"]))
        .chain(items(s, "tools").map(|v| format!("tool:{}", v["id"])))
        .chain(outputs::entries(s).map(|(id, _)| format!("output:{id}")))
}

pub(super) fn output_event(e: &Value) -> Option<&str> {
    if e["type"] == "extension" && root(e) {
        outputs::output_id(&e["data"]["output"])
    } else {
        None
    }
}

#[derive(Default)]
pub(super) struct Order(BTreeMap<String, u64>);

impl Order {
    pub fn previous(s: &Value) -> Self {
        let mut order = Self::default();
        if let Some(saved) = s["timeline"].as_object() {
            for (key, value) in saved {
                if let Some(seq) = value.as_u64() {
                    order.0.insert(key.clone(), seq);
                }
            }
        } else if !mixed(s) {
            // Before the first interleaving, one array already gives the
            // entire relative order. Everything newly observed follows it.
            for (i, key) in keys(s).enumerate() {
                order.0.insert(key, i as u64);
            }
        }
        order
    }

    pub fn note(&mut self, e: &Value) {
        let Some(n) = replay::number(&e["sequence"]) else {
            return;
        };
        if let Some(id) = output_event(e) {
            self.0.entry(format!("output:{id}")).or_insert(n);
            return;
        }
        if !root(e) {
            return;
        }
        let (kind, id) = match e["type"].as_str().and_then(|s| s.split_once('.')) {
            Some(("message", _)) => ("message", &e["data"]["messageId"]),
            Some(("tool", _)) => ("tool", &e["data"]["toolCallId"]),
            _ => return,
        };
        if id.is_string() {
            self.0.entry(format!("{kind}:{id}")).or_insert(n);
        }
    }

    pub fn needs_events(&self, s: &Value) -> bool {
        mixed(s) && keys(s).any(|key| !self.0.contains_key(&key))
    }

    // A provider can publish files only in snapshots. Missing output events
    // must not destroy an otherwise complete message and tool order.
    fn positions(&self, s: &Value) -> Option<serde_json::Map<String, Value>> {
        if !mixed(s) {
            return None;
        }
        let mut positions = serde_json::Map::new();
        for key in keys(s) {
            if let Some(&n) = self.0.get(&key) {
                positions.insert(key, n.into());
            } else if !key.starts_with("output:") {
                return None;
            }
        }
        Some(positions)
    }

    pub fn store(&self, s: &mut Value) {
        if let Some(positions) = self.positions(s) {
            s["timeline"] = Value::Object(positions);
        } else if let Some(obj) = s.as_object_mut() {
            obj.remove("timeline");
        }
    }
}

pub fn needs_backfill(s: &Value) -> bool {
    mixed(s)
        && (s["timeline"].is_null()
            || outputs::entries(s)
                .any(|(id, _)| s["timeline"].get(format!("output:{id}")).is_none()))
        && s["generation"].is_string()
        && s["lastSequence"].is_string()
        && s["timelineRetryAt"].as_i64().unwrap_or_default()
            <= time::OffsetDateTime::now_utc().unix_timestamp()
}

// Old chats remain readable immediately. Only an authenticated view of a
// mixed, completed turn can trigger a read of its original provider journal.
// One in-flight repair across tabs, no database lock during network I/O.
pub fn schedule(app: App, actor: Actor, job: String, outputs: Value) {
    static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let Ok(permit) = SLOT.try_acquire() else {
        return;
    };
    tokio::spawn(async move {
        let _permit = permit;
        if backfill(&app, &actor, &job, outputs).await.is_err() {
            eprintln!("Could not restore a saved turn's display order");
        }
    });
}

async fn backfill(app: &App, actor: &Actor, job: &str, outputs: Value) -> Result<()> {
    let Some((raw, binding)) = sqlx::query_as::<_, (String, String)>(
        "SELECT j.snapshot,j.binding FROM jobs j JOIN chats c ON c.id=j.chat
         WHERE j.id=? AND c.owner=? AND j.state IN ('succeeded','failed','cancelled')
         AND j.snapshot IS NOT NULL AND j.binding IS NOT NULL",
    )
    .bind(job)
    .bind(&actor.user)
    .fetch_optional(&app.db)
    .await?
    else {
        return Ok(());
    };
    let mut s = read_json(&raw)?;
    s["outputs"] = outputs;
    if !needs_backfill(&s) {
        return Ok(());
    }
    let binding = read_json(&binding)?;
    let mut order = Order::default();
    if let Some(end) = s["lastSequence"].as_str().and_then(|n| n.parse().ok())
        && let Ok(agent) = app.core.agent(&actor.token, &binding["provider"])
        && matches!(
            tokio::time::timeout(
                Duration::from_secs(8),
                replay::walk(
                    &agent,
                    job,
                    &Value::Null,
                    &s["generation"],
                    Some(end),
                    |event| {
                        order.note(&event);
                        std::future::ready(true)
                    }
                )
            )
            .await,
            Ok(Some(()))
        )
        && let Some(mut positions) = order.positions(&s)
    {
        // Only a complete journal walk can confirm that a file has no event.
        // Preserve any known position, otherwise record null so reopening
        // the chat won't keep trying to recover the same missing event.
        for (id, _) in outputs::entries(&s) {
            let key = format!("output:{id}");
            positions
                .entry(key.clone())
                .or_insert_with(|| s["timeline"][key].clone());
        }
        // A deleted/changed turn cannot be resurrected. Preserve the original
        // snapshot payload, including any pins, diagnostics and control state.
        sqlx::query("UPDATE jobs SET snapshot=json_remove(json_set(snapshot,'$.timeline',json(?)),'$.timelineRetryAt') WHERE id=? AND snapshot=?")
            .bind(Value::Object(positions).to_string()).bind(job).bind(raw).execute(&app.db).await?;
    } else {
        sqlx::query("UPDATE jobs SET snapshot=json_set(snapshot,'$.timelineRetryAt',unixepoch()+900) WHERE id=? AND snapshot=?")
            .bind(job).bind(raw).execute(&app.db).await?;
    }
    Ok(())
}
