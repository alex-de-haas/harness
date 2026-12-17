use super::{App, Problem, Result, UNAVAILABLE};
use axum::http::StatusCode;
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashSet,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::fs;
use uuid::Uuid;

const TIMEOUT: Duration = Duration::from_secs(8);
const STORAGE: Problem = Problem(
    StatusCode::SERVICE_UNAVAILABLE,
    "connection_storage_error",
    "Не удалось получить или сохранить данные подключения в Core.",
);

fn check(id: &str) -> Result<()> {
    if Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id) {
        Ok(())
    } else {
        Err(UNAVAILABLE)
    }
}

pub(super) fn home(app: &App, id: &str) -> Result<PathBuf> {
    check(id)?;
    Ok(app.data.join("accounts").join(id))
}

pub(super) async fn ensure_home(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder.recursive(true).create(dir).await?;
    if !fs::symlink_metadata(dir).await?.is_dir()
        || !fs::symlink_metadata(dir.parent().ok_or(UNAVAILABLE)?)
            .await?
            .is_dir()
    {
        return Err(UNAVAILABLE);
    }
    Ok(())
}

#[derive(Deserialize)]
struct Keys {
    keys: Vec<String>,
}
#[derive(Deserialize)]
struct Secret {
    value: String,
}

pub(super) async fn available(app: &App) -> Result<HashSet<String>> {
    let result = app
        .internal_request(Method::GET, "/secrets")
        .timeout(TIMEOUT)
        .send()
        .await?
        .error_for_status()
        .map_err(|_| STORAGE)?
        .json::<Keys>()
        .await?;
    Ok(result
        .keys
        .into_iter()
        .filter_map(|s| s.strip_prefix("agent.").map(str::to_owned))
        .collect())
}

pub(super) async fn read(app: &App, id: &str) -> Result<String> {
    check(id)?;
    let result = app
        .internal_request(Method::GET, &format!("/secrets/agent.{id}"))
        .timeout(TIMEOUT)
        .send()
        .await?;
    if result.status() == StatusCode::NOT_FOUND {
        return Err(UNAVAILABLE);
    }
    Ok(result
        .error_for_status()
        .map_err(|_| STORAGE)?
        .json::<Secret>()
        .await?
        .value)
}

pub(super) async fn write(app: &App, id: &str, secret: &str) -> Result<()> {
    check(id)?;
    app.internal_request(Method::PUT, &format!("/secrets/agent.{id}"))
        .timeout(TIMEOUT)
        .json(&json!({"value":secret}))
        .send()
        .await?
        .error_for_status()
        .map_err(|_| STORAGE)?;
    Ok(())
}

pub(super) async fn erase(app: &App, id: &str) -> Result<()> {
    let dir = home(app, id)?;
    app.internal_request(Method::DELETE, &format!("/secrets/agent.{id}"))
        .timeout(TIMEOUT)
        .send()
        .await?
        .error_for_status()
        .map_err(|_| STORAGE)?;
    // A home belongs exclusively to this random ID. Never follow a redirected
    // account root or touch a user's system-wide CLI home.
    match fs::symlink_metadata(dir.parent().ok_or(UNAVAILABLE)?).await {
        Ok(meta) if !meta.is_dir() => return Err(UNAVAILABLE),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
        _ => {}
    }
    match fs::remove_dir_all(dir).await {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
