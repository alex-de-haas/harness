//! App-private Core secrets are authoritative. Only a ChatGPT login needs a
//! local auth.json because the native client reads and rotates its OAuth tokens.
use super::{Account, App, Problem, Result, UNAVAILABLE};
use axum::http::StatusCode;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
};
use uuid::Uuid;

const MAX_SECRET: usize = 16000;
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
    // account root or touch a user's system-wide CODEX_HOME.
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

fn auth_time(raw: &str) -> Result<Option<OffsetDateTime>> {
    if raw.len() > MAX_SECRET {
        return Err(UNAVAILABLE);
    }
    let data: Value = serde_json::from_str(raw).map_err(|_| UNAVAILABLE)?;
    if !data["OPENAI_API_KEY"].is_null()
        || ["access_token", "refresh_token"].iter().any(|key| {
            data["tokens"][key]
                .as_str()
                .is_none_or(|s| s.trim().is_empty())
        })
    {
        return Err(UNAVAILABLE);
    }
    Ok(data["last_refresh"]
        .as_str()
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok()))
}

pub(super) async fn native_secret(dir: &Path) -> Result<Option<String>> {
    let path = dir.join("auth.json");
    match fs::symlink_metadata(&path).await {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(meta) if !meta.is_file() || meta.len() > MAX_SECRET as u64 => return Err(UNAVAILABLE),
        _ => {}
    }
    let mut options = fs::OpenOptions::new();
    #[cfg(target_os = "linux")]
    options.custom_flags(0o400000); // O_NOFOLLOW
    let mut raw = String::new();
    options
        .read(true)
        .open(path)
        .await?
        .take((MAX_SECRET + 1) as u64)
        .read_to_string(&mut raw)
        .await?;
    auth_time(&raw)?;
    Ok(Some(raw))
}

pub(super) async fn reconcile(app: &App, account: &Account, secret: &str) -> Result<()> {
    let stored_time = auth_time(secret)?;
    if let Some(raw) = native_secret(&account.home).await? {
        if raw == secret {
            return Ok(());
        }
        if auth_time(&raw)? > stored_time {
            return write(app, &account.id, &raw).await;
        }
    }
    let temp = account.home.join(format!(".auth-{}", Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.write(true).create_new(true).open(&temp).await?;
    let result = async {
        file.write_all(secret.as_bytes()).await?;
        file.flush().await?;
        drop(file);
        fs::rename(&temp, account.home.join("auth.json")).await
    }
    .await;
    if let Err(e) = result {
        let _ = fs::remove_file(temp).await;
        return Err(e.into());
    }
    Ok(())
}
