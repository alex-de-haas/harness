//! A snapshot preserves the order within each array, but only the event
//! journal tells us where a tool belongs relative to assistant messages.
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
    items(s, "tools").next().is_some() && items(s, "messages").next().is_some()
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
            for (field, kind) in [("messages", "message"), ("tools", "tool")] {
                for (i, v) in items(s, field).enumerate() {
                    order.0.insert(format!("{kind}:{}", v["id"]), i as u64);
                }
            }
        }
        order
    }

    pub fn note(&mut self, e: &Value) {
        if !root(e) {
            return;
        }
        let (kind, id) = match e["type"].as_str().and_then(|s| s.split_once('.')) {
            Some(("message", _)) => ("message", &e["data"]["messageId"]),
            Some(("tool", _)) => ("tool", &e["data"]["toolCallId"]),
            _ => return,
        };
        if id.is_string()
            && let Some(n) = e["sequence"].as_str().and_then(|s| s.parse().ok())
        {
            self.0.entry(format!("{kind}:{id}")).or_insert(n);
        }
    }

    pub fn needs_events(&self, s: &Value) -> bool {
        mixed(s)
            && [("messages", "message"), ("tools", "tool")]
                .into_iter()
                .any(|(field, kind)| {
                    items(s, field).any(|v| !self.0.contains_key(&format!("{kind}:{}", v["id"])))
                })
    }

    // Keep only an index of the actual retained blocks. An incomplete index
    // must not shuffle the known history or masquerade as an exact ordering.
    pub fn store(&self, s: &mut Value) {
        if let Some(obj) = s.as_object_mut() {
            obj.remove("timeline");
        }
        if !mixed(s) || self.needs_events(s) {
            return;
        }
        let mut positions = BTreeMap::new();
        for (field, kind) in [("messages", "message"), ("tools", "tool")] {
            for v in items(s, field) {
                let key = format!("{kind}:{}", v["id"]);
                positions.insert(key.clone(), self.0[&key]);
            }
        }
        s["timeline"] = json!(positions);
    }
}

pub fn needs_backfill(s: &Value) -> bool {
    mixed(s)
        && s["timeline"].is_null()
        && s["generation"].is_string()
        && s["lastSequence"].is_string()
        && s["timelineRetryAt"].as_i64().unwrap_or_default()
            <= time::OffsetDateTime::now_utc().unix_timestamp()
}

// Old chats remain readable immediately. Only an authenticated view of a
// mixed, completed turn can trigger a read of its original provider journal.
// One in-flight repair across tabs, no database lock during network I/O.
pub fn schedule(app: App, actor: Actor, job: String) {
    static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let Ok(permit) = SLOT.try_acquire() else {
        return;
    };
    tokio::spawn(async move {
        let _permit = permit;
        if backfill(&app, &actor, &job).await.is_err() {
            eprintln!("Could not restore a saved turn's display order");
        }
    });
}

async fn backfill(app: &App, actor: &Actor, job: &str) -> Result<()> {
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
    {
        order.store(&mut s);
    }
    // A deleted/changed turn cannot be resurrected. Preserve the original
    // snapshot payload, including any pins, diagnostics and control state.
    if s["timeline"].is_object() {
        sqlx::query("UPDATE jobs SET snapshot=json_remove(json_set(snapshot,'$.timeline',json(?)),'$.timelineRetryAt') WHERE id=? AND snapshot=?")
            .bind(s["timeline"].to_string()).bind(job).bind(raw).execute(&app.db).await?;
    } else {
        sqlx::query("UPDATE jobs SET snapshot=json_set(snapshot,'$.timelineRetryAt',unixepoch()+900) WHERE id=? AND snapshot=?")
            .bind(job).bind(raw).execute(&app.db).await?;
    }
    Ok(())
}
