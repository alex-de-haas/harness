//! One provider run owns one Codex app-server process and one turn.
use crate::{Problem, Result, accounts::ApprovalMode};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::path::PathBuf;
use tokio::sync::{mpsc, oneshot};

#[derive(Clone)]
pub struct Config {
    pub codex: PathBuf,
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub api_key: Option<String>,
}

pub struct Turn {
    pub native_tools: bool,
    pub approval: ApprovalMode,
    pub roots: Vec<PathBuf>,
    pub tracking: Option<(sqlx::SqlitePool, String)>,
    pub thread: Option<String>,
    pub model: String,
    pub effort: Option<String>,
    pub instructions: String,
    pub text: String,
    pub images: Vec<PathBuf>,
    pub tools: Vec<Value>,
}

pub enum Command {
    Cancel,
    Steer {
        text: String,
        reply: oneshot::Sender<Result<()>>,
    },
    Respond {
        id: Value,
        result: Value,
        reply: oneshot::Sender<Result<()>>,
    },
}

mod driver;
mod project;
pub(crate) mod rpc;
use crate::scope;
mod usage;
pub use usage::usage;
#[cfg(test)]
mod tests;

use rpc::Rpc;

fn protocol() -> Problem {
    // RPC errors and child stderr can contain message contents or credentials.
    Problem(
        StatusCode::BAD_GATEWAY,
        "codex_protocol",
        "Codex app-server вернул некорректный ответ или разорвал соединение.",
    )
}

fn inactive() -> Problem {
    Problem(
        StatusCode::CONFLICT,
        "turn_not_active",
        "Текущий ход Codex недоступен для этого действия.",
    )
}

pub async fn models(config: Config) -> Result<Value> {
    let mut rpc = Rpc::start(&config).await?;
    let mut models = vec![];
    let mut default = None;
    let mut cursor = Value::Null;
    let mut seen = std::collections::HashSet::new();
    loop {
        let response = rpc
            .call(
                "model/list",
                json!({
                    "limit":100, "includeHidden":false, "cursor":cursor
                }),
            )
            .await?;
        for entry in response["data"].as_array().ok_or_else(protocol)? {
            if entry["hidden"] == true {
                continue;
            }
            let Some(id) = entry["model"]
                .as_str()
                .filter(|id| !id.is_empty())
                .or_else(|| entry["id"].as_str().filter(|id| !id.is_empty()))
            else {
                continue;
            };
            let efforts: Vec<_> = entry["supportedReasoningEfforts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|effort| effort["reasoningEffort"].as_str())
                .collect();
            if entry["isDefault"] == true {
                default = Some(id.to_owned());
            }
            models.push(json!({"id":id, "name":entry["displayName"].as_str().unwrap_or(id),
                "reasoningEfforts":efforts, "defaultReasoningEffort":entry["defaultReasoningEffort"]}));
        }
        let Some(next) = response["nextCursor"].as_str().filter(|s| !s.is_empty()) else {
            break;
        };
        if !seen.insert(next.to_owned()) || seen.len() > 32 {
            return Err(protocol());
        }
        cursor = json!(next);
    }
    rpc.close().await?;
    let first = models.first().ok_or_else(protocol)?;
    Ok(json!({"models":models,"defaultModel":default.as_deref().or_else(|| first["id"].as_str())}))
}

async fn publish(events: &mpsc::Sender<Value>, event: Value) -> Result<()> {
    events.send(event).await.map_err(|_| inactive())
}

// Bind the administrator's selection on both start/resume and turn/start.
// A resumed thread may remember a less restrictive setting.
struct Access {
    sandbox: &'static str,
    policy: &'static str,
    reviewer: &'static str,
    turn_policy: Value,
}
impl Access {
    fn new(mode: ApprovalMode, roots: &[PathBuf]) -> Self {
        match mode {
            ApprovalMode::FullAccess => Self {
                sandbox: "danger-full-access",
                policy: "never",
                reviewer: "user",
                turn_policy: json!({"type":"dangerFullAccess"}),
            },
            ApprovalMode::User | ApprovalMode::AutoReview => Self {
                sandbox: "workspace-write",
                policy: "on-request",
                reviewer: match mode {
                    ApprovalMode::AutoReview => "auto_review",
                    _ => "user",
                },
                turn_policy: json!({"type":"workspaceWrite","writableRoots":roots,"networkAccess":false,
                                    "excludeSlashTmp":true,"excludeTmpdirEnvVar":true}),
            },
        }
    }
}

async fn begin(
    config: &Config,
    turn: &Turn,
    events: &mpsc::Sender<Value>,
    start_attempted: &mut bool,
) -> Result<(Rpc, String, String)> {
    let mut rpc = Rpc::start(config).await?;
    let cwd = turn.roots.first().unwrap_or(&config.cwd);
    let access = Access::new(turn.approval, &turn.roots);
    let mut params = json!({
        "cwd":cwd, "model":turn.model, "developerInstructions":turn.instructions,
        "sandbox":access.sandbox, "approvalPolicy":access.policy, "approvalsReviewer":access.reviewer
    });
    if let Some(effort) = &turn.effort {
        params["config"] = json!({"model_reasoning_effort":effort});
    }
    let method = if let Some(id) = &turn.thread {
        params["threadId"] = json!(id);
        "thread/resume"
    } else {
        params["ephemeral"] = json!(false);
        params["dynamicTools"] = json!(turn.tools);
        "thread/start"
    };
    let response = rpc.call(method, params).await?;
    let thread = response["thread"]["id"]
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && turn
                    .thread
                    .as_deref()
                    .is_none_or(|expected| *id == expected)
        })
        .ok_or_else(protocol)?
        .to_owned();
    publish(
        events,
        json!({"type":"session.bound","data":{"threadId":thread}}),
    )
    .await?;
    let mut input = vec![json!({"type":"text","text":turn.text})];
    input.extend(
        turn.images
            .iter()
            .map(|path| json!({"type":"localImage","path":path})),
    );
    // Admission may be interrupted between spawning app-server and sending
    // the first prompt. Persist PID and thread before crossing that boundary.
    if let Some((db, run)) = &turn.tracking {
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
        let saved = sqlx::query(
            "UPDATE runs SET process_id=? WHERE id=? AND terminal=0 AND process_id IS NULL",
        )
        .bind(rpc.process_id()?)
        .bind(run)
        .execute(&mut *tx)
        .await?;
        if saved.rows_affected() != 1 {
            return Err(inactive());
        }
        sqlx::query("UPDATE sessions SET thread=? WHERE id=(SELECT session FROM runs WHERE id=?)")
            .bind(&thread)
            .bind(run)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    *start_attempted = true;
    let response = rpc.call("turn/start", json!({
        "threadId":thread, "input":input, "model":turn.model, "effort":turn.effort, "cwd":cwd,
        "approvalPolicy":access.policy, "approvalsReviewer":access.reviewer, "sandboxPolicy":access.turn_policy
    })).await?;
    let id = response["turn"]["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(protocol)?
        .to_owned();
    publish(events, json!({"type":"turn.started","data":{"turnId":id}})).await?;
    Ok((rpc, thread, id))
}

pub async fn run(
    config: Config,
    turn: Turn,
    mut commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<Value>,
) -> Result<()> {
    if !turn.native_tools {
        return Err(protocol());
    }
    // Cancellation must also work during a slow login/start. Never send text
    // until Codex has assigned and confirmed the expected turn ID.
    let mut start_attempted = false;
    let ready = {
        let start = begin(&config, &turn, &events, &mut start_attempted);
        tokio::pin!(start);
        loop {
            tokio::select! {
                biased;
                command = commands.recv() => match command {
                    Some(Command::Steer { reply, .. } | Command::Respond { reply, .. }) => {
                        let _ = reply.send(Err(inactive()));
                    }
                    Some(Command::Cancel) | None => break None,
                },
                result = &mut start => break Some(result?),
            }
        }
    };
    let status = if let Some((mut rpc, thread, id)) = ready {
        let status = driver::drive(
            &mut rpc,
            &thread,
            &id,
            &turn.tools,
            &config.home,
            &mut commands,
            &events,
        )
        .await;
        rpc.close().await?;
        status?
    } else if start_attempted {
        // Cancellation interrupted turn/start before its acknowledgement.
        // Let the worker check the durable send fence just like a lost reply.
        return Err(protocol());
    } else {
        "cancelled"
    };
    publish(
        &events,
        json!({"type":"turn.completed","data":{"status":status}}),
    )
    .await
}
