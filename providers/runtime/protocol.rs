use crate::{Result, accounts::ApprovalMode};
use serde_json::Value;
use std::path::PathBuf;
use tokio::sync::oneshot;

#[derive(Clone)]
pub struct Config {
    #[allow(dead_code, reason = "Only CLI providers use local process paths")]
    pub executable: PathBuf,
    pub endpoint: String,
    pub auth: String,
    #[allow(dead_code, reason = "Only CLI providers use local process paths")]
    pub home: PathBuf,
    #[allow(dead_code, reason = "Only CLI providers use local process paths")]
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
        #[allow(
            dead_code,
            reason = "Only adapters with live input consume steering text"
        )]
        text: String,
        reply: oneshot::Sender<Result<()>>,
    },
    Respond {
        id: Value,
        result: Value,
        reply: oneshot::Sender<Result<()>>,
    },
}
