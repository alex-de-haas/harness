//! Device authorization uses a fresh, isolated Codex process. Only the public
//! verification URL and one-time user code leave the process via HTTP.
use super::{App, Problem, Result, Value, commit, credentials, fail, json, pending};
use crate::native::{Config, rpc::Rpc};
use axum::http::StatusCode;
use std::time::Duration;
use tokio::time::{interval, timeout};

const FAILED: Problem = Problem(
    StatusCode::BAD_GATEWAY,
    "device_login_failed",
    "Не удалось выполнить вход через ChatGPT. Проверьте доступность входа по коду устройства.",
);

pub(super) fn challenge(result: &Value) -> Result<Value> {
    let url = result["verificationUrl"]
        .as_str()
        .and_then(|s| reqwest::Url::parse(s).ok())
        .filter(|url| {
            url.origin().ascii_serialization() == "https://auth.openai.com"
                && url.username().is_empty()
                && url.password().is_none()
        })
        .ok_or(FAILED)?;
    let code = result["userCode"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 64 && !s.chars().any(char::is_control))
        .ok_or(FAILED)?;
    Ok(json!({"verificationUrl":url.as_str(),"userCode":code}))
}

pub(super) async fn start(app: &App, id: &str) -> Result<Value> {
    let home = credentials::home(app, id)?;
    credentials::ensure_home(&home).await?;
    let config = Config {
        codex: app.executable.clone(),
        cwd: home.clone(),
        home,
        api_key: None,
    };
    let mut rpc = Rpc::start(&config).await?;
    let response = rpc
        .call("account/login/start", json!({"type":"chatgptDeviceCode"}))
        .await?;
    let challenge = challenge(&response)?;
    let (app, id) = (app.clone(), id.to_owned());
    tokio::spawn(async move {
        let outcome = timeout(
            Duration::from_secs(900),
            wait(&app, &id, &mut rpc, &response["loginId"]),
        )
        .await;
        let closed = rpc.close().await;
        let result = async {
            closed?;
            outcome.map_err(|_| FAILED)??;
            let raw = credentials::native_secret(&config.home)
                .await?
                .ok_or(FAILED)?;
            commit(&app, &id, &raw).await
        }
        .await;
        if result.is_err() {
            let _ = fail(&app, &id).await;
            let _ = tokio::fs::remove_file(config.home.join("auth.json")).await;
        }
    });
    Ok(challenge)
}

async fn wait(app: &App, id: &str, rpc: &mut Rpc, login_id: &Value) -> Result<()> {
    let mut check = interval(Duration::from_secs(1));
    loop {
        let message = if let Some(msg) = rpc.queued.pop_front() {
            msg
        } else {
            tokio::select! {
                _ = check.tick() => {
                    if !pending(app, id).await? { return Err(FAILED); }
                    continue;
                }
                msg = rpc.read() => msg?,
            }
        };
        if !message["id"].is_null() {
            if !message["method"].is_null() {
                rpc.reject(&message["id"]).await?;
            }
        } else if message["method"] == "account/login/completed" {
            let params = &message["params"];
            if params["success"] == true && (login_id.is_null() || &params["loginId"] == login_id) {
                return Ok(());
            }
            return Err(FAILED);
        }
    }
}
