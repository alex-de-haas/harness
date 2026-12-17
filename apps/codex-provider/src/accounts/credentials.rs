include!("../../../../providers/agent/vault.rs");
use super::Account;
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
const MAX_SECRET: usize = 16000;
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
