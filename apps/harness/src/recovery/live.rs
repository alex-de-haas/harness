//! Ephemeral display updates only. The worker remains the sole owner of
//! durable checkpoints, tool output, decisions, and run state.
use super::{
    replay::{self, Blocks},
    *,
};
use axum::body::{Body, Bytes};
use std::convert::Infallible;
use tokio::sync::mpsc;

pub(super) async fn stream(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param((chat, job)): Param<(String, String)>,
) -> Result<Response> {
    let row = sqlx::query(
        "SELECT j.binding,j.snapshot FROM jobs j JOIN chats c ON c.id=j.chat
         WHERE c.owner=? AND j.chat=? AND j.id=? AND j.state='running'
         AND j.binding IS NOT NULL AND j.snapshot IS NOT NULL",
    )
    .bind(actor.user)
    .bind(&chat)
    .bind(&job)
    .fetch_one(&app.db)
    .await?;
    let binding = read_json(row.get("binding"))?;
    let mut snapshot = read_json(row.get("snapshot"))?;
    if snapshot["ref"]["id"] != job
        || !snapshot["generation"].is_string()
        || !snapshot["cursor"].is_string()
    {
        return Err(missing());
    }
    let shared = app.feeds.preview(&chat, &job, &actor.token, &snapshot);
    let agent = app.core.agent(&actor.token, &binding["provider"])?;
    let cooling = app.feeds.cooling(&job, &snapshot);
    let through = snapshot["lastSequence"]
        .as_str()
        .and_then(|n| n.parse::<u64>().ok())
        .ok_or_else(missing)?;
    let sequence = through.to_string();
    let mode = if shared.is_some() {
        "shared"
    } else if cooling {
        "retry"
    } else {
        "direct"
    };
    // Drop child blocks before indexing: native agents can reuse parent IDs.
    for key in ["messages", "tools"] {
        if let Some(items) = snapshot[key].as_array_mut() {
            items.retain(root);
        }
    }
    let messages = Blocks::new(&snapshot, "messages");
    let tools = Blocks::new(&snapshot, "tools");
    let checkpoint = json!({"cursor":snapshot["cursor"],"lastSequence":snapshot["lastSequence"]});
    let generation = snapshot["generation"].take();
    // One buffered frame bounds memory on slow clients. A disconnected
    // browser cancels even a provider read that has not received any data.
    let (tx, rx) = mpsc::channel::<Value>(1);
    let view = View {
        job: job.clone(),
        messages,
        tools,
        rx,
        pending: None,
    };
    tokio::spawn(async move {
        let feed = async {
            if let Some(mut previews) = shared {
                let mut index = 0;
                loop {
                    let batch = previews.borrow_and_update()[index..].to_vec();
                    index += batch.len();
                    for event in batch {
                        // The worker can keep the same stream across several
                        // commits. Each viewer starts at its own saved state.
                        if !visible(&event) || replay::number(&event["sequence"]) <= Some(through) {
                            continue;
                        }
                        if tx.send((*event).clone()).await.is_err() {
                            return;
                        }
                    }
                    if previews.changed().await.is_err() {
                        return;
                    }
                }
            }
            if cooling {
                return;
            }
            // A different grant or a worker still recovering the checkpoint
            // must use the viewer's own authorized provider request.
            replay::walk(
                &agent,
                &job,
                &checkpoint,
                &generation,
                None,
                |event: Value| {
                    let tx = &tx;
                    async move {
                        if !visible(&event) {
                            return true;
                        }
                        tx.send(event).await.is_ok()
                    }
                },
            )
            .await;
        };
        tokio::select! {
            _ = tx.closed() => {},
            _ = tokio::time::sleep(Duration::from_secs(30)) => {},
            _ = feed => {},
        }
    });
    let body = futures_util::stream::unfold(view, |mut view| async move {
        loop {
            let event = view.batch().await?;
            if let Some(message) = update(&view.job, &event, &mut view.messages, &mut view.tools) {
                let frame = json!({"job":view.job,"sequence":event["sequence"],"message":message});
                let line = format!("{frame}\n");
                if line.len() > 2 * 1024 * 1024 {
                    return None;
                }
                return Some((Ok::<_, Infallible>(Bytes::from(line)), view));
            }
        }
    });
    Ok((
        [
            ("content-type", "application/x-ndjson"),
            ("x-harness-feed", mode),
            ("x-harness-sequence", sequence.as_str()),
            ("x-accel-buffering", "no"),
        ],
        Body::from_stream(body),
    )
        .into_response())
}

pub(super) fn visible(event: &Value) -> bool {
    event["source"]["agentId"] == "root"
        && (matches!(
            event["type"].as_str(),
            Some(
                "message.started"
                    | "message.delta"
                    | "message.completed"
                    | "tool.started"
                    | "tool.completed"
            )
        ) || generating_image(event).is_some())
}

fn generating_image(event: &Value) -> Option<&str> {
    let id = timeline::output_event(event)?;
    let output = &event["data"]["output"];
    (output["kind"] == "image" && output["state"] == "generating").then_some(id)
}

struct View {
    job: String,
    messages: Blocks,
    tools: Blocks,
    rx: mpsc::Receiver<Value>,
    pending: Option<Value>,
}

impl View {
    // Merge consecutive fragments of the same draft before serializing
    // the whole block. Never coalesce across a tool, correction or answer.
    async fn batch(&mut self) -> Option<Value> {
        let mut first = match self.pending.take() {
            Some(pending) => pending,
            None => self.rx.recv().await?,
        };
        if first["type"] == "message.delta" && first["data"]["text"].is_string() {
            let deadline = tokio::time::Instant::now() + Duration::from_millis(40);
            while let Ok(Some(next)) = tokio::time::timeout_at(deadline, self.rx.recv()).await {
                if next["type"] == "message.delta"
                    && next["data"]["messageId"] == first["data"]["messageId"]
                    && let Some(s) = next["data"]["text"].as_str()
                    && let Value::String(text) = &mut first["data"]["text"]
                {
                    text.push_str(s);
                    first["sequence"] = next["sequence"].clone();
                } else {
                    self.pending = Some(next);
                    break;
                }
            }
        }
        Some(first)
    }
}

fn update(job: &str, event: &Value, messages: &mut Blocks, tools: &mut Blocks) -> Option<Value> {
    let kind = event["type"].as_str()?;
    let data = &event["data"];
    match kind {
        "extension" => {
            // Only reserve a place. Files, names and URLs must come from
            // the authenticated history after the transfer worker saves them.
            let id = generating_image(event)?;
            Some(
                json!({"id":format!("{job}:output:{id}"),"role":"output","text":"",
                "output":{"id":id,"kind":"image","state":"generating"}}),
            )
        }
        "message.started" | "message.delta" | "message.completed" => {
            let id = data["messageId"].as_str()?;
            messages.event(event, "messageId", kind);
            let block = messages.slot(id);
            if !matches!(block["role"].as_str(), Some("assistant" | "system")) {
                return None;
            }
            api::message(job, &Value::Null, block)
        }
        "tool.started" | "tool.completed" => {
            let id = data["toolCallId"].as_str()?;
            tools.event(event, "toolCallId", kind);
            let block = tools.slot(id);
            block["name"].as_str()?;
            if let Some(duration) = data["command"]["durationMs"].as_u64() {
                block["durationMs"] = json!(duration);
            }
            Some(api::tool(job, block))
        }
        _ => None,
    }
}
