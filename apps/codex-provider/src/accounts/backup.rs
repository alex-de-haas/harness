//! Core's settings-only backup accepts one root JSON file. Keep the durable
//! settings there and project them into SQLite for atomic run admission. Never
//! include secrets, pending login challenges, thread data, or agent output.
use super::{App, ApprovalMode, INVALID, Result, Settings, Uuid, credentials};
use serde::{Deserialize, Serialize};
use sqlx::{Row, Sqlite, Transaction};
use std::io::ErrorKind;
use tokio::{fs, io::AsyncWriteExt};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Connection {
    id: String,
    revision: i64,
    settings_revision: i64,
    auth: String,
    settings: Settings,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Backup {
    version: u8,
    connections: Vec<Connection>,
}

pub(super) async fn load(app: &App) -> Result<()> {
    let path = app.data.join("connections.json");
    let mut tx = app.db.begin().await?;
    match fs::symlink_metadata(&path).await {
        Err(err) if err.kind() == ErrorKind::NotFound => return save(app, tx).await,
        Err(err) => return Err(err.into()),
        Ok(meta) if !meta.is_file() || meta.len() > 4 * 1024 * 1024 => return Err(INVALID),
        _ => {}
    }
    let backup: Backup = serde_json::from_slice(&fs::read(path).await?)?;
    if backup.version != 1 || backup.connections.len() > 256 {
        return Err(INVALID);
    }
    sqlx::query("DELETE FROM accounts WHERE status='ready'")
        .execute(&mut *tx)
        .await?;
    let mut ids = std::collections::HashSet::new();
    for entry in backup.connections {
        credentials::home(app, &entry.id)?;
        if entry.revision < 1 || entry.settings_revision < 1 || !ids.insert(entry.id.clone()) {
            return Err(INVALID);
        }
        let roles = entry.settings;
        let name = roles.validate(&entry.auth)?;
        sqlx::query(
            "INSERT INTO accounts(id,name,revision,settings_revision,auth,agent,stt,tts,live,approval_mode,status)
            VALUES(?,?,?,?,?,?,?,?,?,?,'ready')
            ON CONFLICT(id) DO UPDATE SET status='ready',approval_mode=excluded.approval_mode
            WHERE accounts.status='pending' AND accounts.auth=excluded.auth",
        )
        .bind(entry.id)
        .bind(name)
        .bind(entry.revision)
        .bind(entry.settings_revision)
        .bind(entry.auth)
        .bind(roles.agent)
        .bind(roles.stt)
        .bind(roles.tts)
        .bind(roles.live)
        .bind(roles.approval_mode.unwrap_or_default().key())
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn save(app: &App, mut tx: Transaction<'_, Sqlite>) -> Result<()> {
    let connections = sqlx::query("SELECT id,name,revision,settings_revision,auth,agent,stt,tts,live,status,approval_mode FROM accounts WHERE status='ready' ORDER BY rowid")
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(|row| {
            Ok(Connection {
                id: row.get("id"),
                revision: row.get("revision"),
                settings_revision: row.get("settings_revision"),
                auth: row.get("auth"),
                settings: Settings {
                    name: row.get("name"),
                    agent: row.get("agent"),
                    stt: row.get("stt"),
                    tts: row.get("tts"),
                    live: row.get("live"),
                    approval_mode: Some(ApprovalMode::read(row)?),
                },
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let bytes = serde_json::to_vec(&Backup {
        version: 1,
        connections,
    })?;
    let temp = app.data.join(format!(".connections-{}", Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.write(true).create_new(true).open(&temp).await?;
    file.write_all(&bytes).await?;
    file.sync_all().await?;
    drop(file);
    fs::rename(&temp, app.data.join("connections.json")).await?;
    tx.commit().await?;
    Ok(())
}
