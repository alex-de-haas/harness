//! Claude Code print/stream-json. The shared runtime owns the run, its
//! authorizations and its event log; the CLI owns only the native session.
pub use crate::protocol::{Command, Config, Turn};
use crate::{Problem, Result};
use axum::http::StatusCode;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::time::Duration;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{sync::mpsc, time::timeout};
use uuid::Uuid;

mod control;
mod process;
mod projection;
#[cfg(test)]
mod tests;
use control::{Action, Control};
use process::Pipe;

fn protocol() -> Problem {
    // Do not surface the CLI's raw stderr, account summary or error payload.
    Problem(
        StatusCode::BAD_GATEWAY,
        "claude_protocol",
        "Claude Code не подтвердил операцию или разорвал соединение.",
    )
}
fn inactive() -> Problem {
    Problem(
        StatusCode::CONFLICT,
        "turn_not_active",
        "Действие недоступно для этого хода Claude Code.",
    )
}
fn text(v: &Value) -> Result<&str> {
    v.as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(protocol)
}
fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn event(kind: &str, data: Value) -> Value {
    json!({"type":kind,"source":{"agentId":"root"},"data":data})
}
fn valid_model(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-:[]".contains(&b))
}
async fn publish(tx: &mpsc::Sender<Value>, v: Value) -> Result<()> {
    tx.send(v).await.map_err(|_| inactive())
}

// An SDK-hosted MCP server can receive initialize and tools/list before
// Claude has acknowledged the outer initialization request.
async fn handshake(pipe: &mut Pipe, control: &mut Control, request: Value) -> Result<Value> {
    let id = Uuid::new_v4().to_string();
    timeout(Duration::from_secs(30), async {
        pipe.send(&json!({"type":"control_request","request_id":id,"request":request}))
            .await?;
        loop {
            let frame = pipe.read().await?;
            match frame["type"].as_str() {
                Some("control_response") if frame["response"]["request_id"] == id => {
                    let response = &frame["response"];
                    if response["subtype"] != "success" || !response["response"].is_object() {
                        return Err(protocol());
                    }
                    return Ok(response["response"].clone());
                }
                Some("control_request" | "control_cancel_request") => {
                    match control.receive(&frame, false)? {
                        Action::Reply(answer) => pipe.send(&answer).await?,
                        Action::Ignore => {}
                        Action::Event(_) => return Err(protocol()),
                    }
                }
                Some("result") => return Err(protocol()),
                _ => {}
            }
        }
    })
    .await
    .map_err(|_| protocol())?
}

async fn inspect(config: &Config, limits: bool) -> Result<Value> {
    let mut pipe = Pipe::spawn(config, None)?;
    let mut control = Control::default();
    let init = control.initialize("");
    let result = async {
        let reply = handshake(&mut pipe, &mut control, init).await?;
        if limits {
            handshake(
                &mut pipe,
                &mut control,
                json!({"subtype":"get_usage","skip_behaviors":true}),
            )
            .await
        } else {
            Ok(reply)
        }
    }
    .await;
    pipe.close().await?;
    result
}

fn catalog(reply: &Value) -> Result<Value> {
    let mut models = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for model in array(&reply["models"]) {
        let Some(id) = model["value"].as_str().filter(|s| valid_model(s)) else {
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        let levels: Vec<_> = array(&model["supportedEffortLevels"])
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| matches!(*s, "low" | "medium" | "high" | "xhigh" | "max"))
            .collect();
        models.push(json!({"id":id,"name":model["displayName"].as_str().unwrap_or(id),"reasoningEfforts":levels}));
    }
    let first = &models.first().ok_or_else(protocol)?["id"];
    Ok(json!({"defaultModel":first,"models":models}))
}

pub async fn models(config: Config) -> Result<Value> {
    catalog(&inspect(&config, false).await?)
}

fn limits(data: &Value) -> Value {
    let mut rows = Vec::new();
    for (field, title) in [
        ("five_hour", "5 часов"),
        ("seven_day", "Неделя"),
        ("seven_day_opus", "Opus · неделя"),
        ("seven_day_sonnet", "Sonnet · неделя"),
        ("seven_day_oauth_apps", "OAuth · неделя"),
    ] {
        let meter = &data["rate_limits"][field];
        let Some(value) = meter["utilization"].as_u64().filter(|n| *n <= 100) else {
            continue;
        };
        let reset = meter["resets_at"]
            .as_str()
            .filter(|t| OffsetDateTime::parse(t, &Rfc3339).is_ok());
        rows.push(json!({"label":title,"unit":"percent","remaining":100-value,"resetsAt":reset}));
    }
    let now = OffsetDateTime::now_utc().format(&Rfc3339).ok();
    json!({"available":!rows.is_empty(),"observedAt":now,"data":{"observedAt":now,
        "state":if rows.is_empty(){"unavailable"}else{"available"},"rows":rows}})
}
pub async fn usage(config: Config) -> Value {
    if config.auth == "claude-token"
        && let Ok(Ok(reply)) = timeout(Duration::from_secs(9), inspect(&config, true)).await
    {
        return limits(&reply);
    }
    limits(&Value::Null)
}

async fn input(turn: &Turn, thread: &str) -> Result<Value> {
    let mut blocks = Vec::new();
    let mut bytes = turn.text.len();
    for image in &turn.images {
        let file = tokio::fs::read(image).await?;
        bytes = bytes.saturating_add(file.len());
        let mime = if file.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if file.starts_with(&[0xff, 0xd8, 0xff]) {
            "image/jpeg"
        } else if file.starts_with(b"GIF87a") || file.starts_with(b"GIF89a") {
            "image/gif"
        } else if file.starts_with(b"RIFF") && file.get(8..12) == Some(b"WEBP") {
            "image/webp"
        } else {
            return Err(protocol());
        };
        if bytes > 25 * 1024 * 1024 {
            return Err(protocol());
        }
        blocks.push(json!({"type":"image","source":{"type":"base64","media_type":mime,"data":STANDARD.encode(file)}}));
    }
    if !turn.text.is_empty() {
        blocks.push(json!({"type":"text","text":turn.text}));
    }
    if blocks.is_empty() {
        return Err(protocol());
    }
    Ok(
        json!({"type":"user","session_id":thread,"parent_tool_use_id":null,
        "message":{"role":"user","content":blocks}}),
    )
}

async fn track(pipe: &Pipe, turn: &Turn, thread: &str) -> Result<()> {
    if let Some((db, run)) = &turn.tracking {
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
        let marked = sqlx::query(
            "UPDATE runs SET process_id=? WHERE id=? AND terminal=0 AND process_id IS NULL",
        )
        .bind(pipe.pid()?)
        .bind(run)
        .execute(&mut *tx)
        .await?;
        if marked.rows_affected() != 1 {
            return Err(inactive());
        }
        let bound=sqlx::query("UPDATE sessions SET thread=? WHERE id=(SELECT session FROM runs WHERE id=?) AND (thread IS NULL OR thread=?)")
            .bind(thread).bind(run).bind(thread).execute(&mut *tx).await?;
        if bound.rows_affected() != 1 {
            return Err(inactive());
        }
        tx.commit().await?;
    }
    Ok(())
}

async fn drive(
    pipe: &mut Pipe,
    turn: &Turn,
    thread: &str,
    mut control: Control,
    commands: &mut mpsc::Receiver<Command>,
    events: &mpsc::Sender<Value>,
) -> Result<&'static str> {
    {
        let setup = async {
            let init = control.initialize(&turn.instructions);
            let receipt = handshake(pipe, &mut control, init).await?;
            let full = turn.native_tools
                && matches!(turn.approval, crate::accounts::ApprovalMode::FullAccess);
            if !full
                && !matches!(
                    receipt["current_permission_mode"].as_str(),
                    Some("default" | "manual")
                )
            {
                return Err(protocol());
            }
            let prompt = input(turn, thread).await?;
            track(pipe, turn, thread).await?;
            publish(events, event("session.bound", json!({"threadId":thread}))).await?;
            pipe.send(&prompt).await
        };
        tokio::pin!(setup);
        loop {
            tokio::select! {
                biased;
                cmd=commands.recv()=>match cmd{
                    None|Some(Command::Cancel)=>return Ok("cancelled"),
                    Some(Command::Steer{reply,..}|Command::Respond{reply,..})=>{let _=reply.send(Err(inactive()));}
                },
                _=events.closed()=>return Err(inactive()),
                result=&mut setup=>{result?;break;}
            }
        }
    }
    publish(
        events,
        event("turn.started", json!({"turnId":Uuid::new_v4().to_string()})),
    )
    .await?;
    let mut projection = projection::Projection::default();
    loop {
        let frame = tokio::select! {
            biased;
            cmd=commands.recv()=>match cmd {
                None|Some(Command::Cancel)=>{
                    let interrupt=json!({"type":"control_request","request_id":Uuid::new_v4().to_string(),
                        "request":{"subtype":"interrupt"}});
                    let _=timeout(Duration::from_millis(300),pipe.send(&interrupt)).await;
                    return Ok("cancelled");
                }
                // A second streamed user message is another turn. There is
                // no delivery receipt for steering the already active turn.
                Some(Command::Steer{reply,text})=>{drop(text);let _=reply.send(Err(inactive()));continue;}
                Some(Command::Respond{id,result,reply})=>{
                    match control.complete(&id,&result){
                        Ok(answer)=>{pipe.send(&answer).await?;let _=reply.send(Ok(()));}
                        Err(e)=>{let _=reply.send(Err(e));}
                    }
                    continue;
                }
            },
            _=events.closed()=>return Err(inactive()),
            value=pipe.read()=>value?
        };
        if matches!(
            frame["type"].as_str(),
            Some("control_request" | "control_cancel_request")
        ) {
            match control.receive(&frame, true)? {
                Action::Event(e) => publish(events, e).await?,
                Action::Reply(answer) => pipe.send(&answer).await?,
                Action::Ignore => {}
            }
            continue;
        }
        if frame["parent_tool_use_id"].is_null()
            && frame["session_id"].is_string()
            && frame["session_id"] != thread
        {
            return Err(protocol());
        }
        for item in projection.observe(&frame) {
            publish(events, item).await?;
        }
        if frame["type"] == "result" && frame["parent_tool_use_id"].is_null() {
            if frame["session_id"] != thread {
                return Err(protocol());
            }
            return Ok(
                if frame["subtype"] == "success" && frame["is_error"] == false {
                    "succeeded"
                } else {
                    "failed"
                },
            );
        }
    }
}

pub async fn run(
    config: Config,
    turn: Turn,
    mut commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<Value>,
) -> Result<()> {
    let thread = turn
        .thread
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let control = Control::new(&turn)?;
    let mut pipe = Pipe::spawn(&config, Some((&turn, &thread)))?;
    let status = drive(&mut pipe, &turn, &thread, control, &mut commands, &events).await;
    pipe.close().await?;
    publish(&events, event("turn.completed", json!({"status":status?}))).await
}
