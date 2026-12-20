//! Each immutable credential has a random account ID. A change of billing
//! identity requires a new account, so saved implementation IDs cannot switch keys.
use crate::{App, Problem, Reply, Result, speech};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::{get as route_get, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Row, sqlite::SqliteRow};
use std::path::PathBuf;
use tokio::sync::Mutex;
use uuid::Uuid;

mod backup;
const COOKIE: &str = "haas_codex_session=";
const REQUEST_HEADER: &str = "x-codex-request";
#[path = "../../../providers/agent/browser.rs"]
mod browser;
mod credentials;
mod login;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    #[default]
    User,
    AutoReview,
    FullAccess,
}

impl ApprovalMode {
    const ALL: [Self; 3] = [Self::User, Self::AutoReview, Self::FullAccess];

    fn key(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::AutoReview => "auto_review",
            Self::FullAccess => "full_access",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == value)
    }

    fn read(row: &SqliteRow) -> Result<Self> {
        Self::parse(row.try_get("approval_mode")?).ok_or(INVALID)
    }
}

#[derive(Clone)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub revision: String,
    pub ready: bool,
    pub approval_mode: ApprovalMode,
    pub home: PathBuf,
    pub api_key: Option<String>,
}

const INVALID: Problem = Problem(
    StatusCode::BAD_REQUEST,
    "connection_invalid",
    "Проверьте название, способ входа и назначения подключения.",
);
const UNAVAILABLE: Problem = Problem(
    StatusCode::CONFLICT,
    "connection_unavailable",
    "Подключение отключено или требуется повторный вход.",
);
const BUSY: Problem = Problem(
    StatusCode::CONFLICT,
    "connection_busy",
    "Дождитесь завершения активных запусков и обновите список.",
);
// Serialize ChatGPT file reconciliation, login commit and retirement. Neither
// speech requests nor the lifetime of a device login hold this lock.
pub(crate) static MUTATION: Mutex<()> = Mutex::const_new(());

pub fn routes() -> Router<App> {
    Router::new()
        .merge(browser::routes())
        .route("/api/connections", route_get(inventory).post(create))
        .route("/api/connections/{id}", put(update).delete(remove))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(axum::middleware::from_fn(browser::no_store))
}

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS accounts (
    id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, revision INTEGER NOT NULL,
    settings_revision INTEGER NOT NULL DEFAULT 1,
    auth TEXT NOT NULL CHECK (auth IN ('api','chatgpt')),
    agent INTEGER NOT NULL, stt INTEGER NOT NULL, tts INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending','ready','failed','deleting')),
    CHECK (auth = 'api' OR (stt = 0 AND tts = 0))
)";

pub async fn init(app: &App) -> Result<()> {
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query(SCHEMA).execute(&mut *tx).await?;
    let migrated: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('accounts') WHERE name='approval_mode')",
    )
    .fetch_one(&mut *tx)
    .await?;
    if !migrated {
        sqlx::query(
            "ALTER TABLE accounts ADD COLUMN approval_mode TEXT NOT NULL DEFAULT 'user'
             CHECK (approval_mode IN ('user','auto_review','full_access'))",
        )
        .execute(&mut *tx)
        .await?;
    }
    let has_live: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('accounts') WHERE name='live')",
    )
    .fetch_one(&mut *tx)
    .await?;
    if !has_live {
        sqlx::query(
            "ALTER TABLE accounts ADD COLUMN live INTEGER NOT NULL DEFAULT 0
             CHECK (live = 0 OR (live = 1 AND auth = 'api'))",
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    backup::load(app).await?;
    // A previous process may have stopped between Core and SQLite commits.
    sqlx::query("UPDATE accounts SET status='deleting' WHERE status IN ('pending','failed')")
        .execute(&app.db)
        .await?;
    for id in sqlx::query_scalar::<_, String>("SELECT id FROM accounts WHERE status='deleting'")
        .fetch_all(&app.db)
        .await?
    {
        // Keep a tombstone until both stores have acknowledged cleanup.
        let _ = cleanup(app, &id).await;
    }
    Ok(())
}
const CSS: &str = include_str!("../settings/settings.css");
const JS: &str = include_str!("../settings/settings.js");

fn enabled(row: &SqliteRow, kind: &str) -> bool {
    match kind {
        "agent" => row.get("agent"),
        "speech-to-text" => row.get::<&str, _>("auth") == "api" && row.get("stt"),
        "live" => row.get::<&str, _>("auth") == "api" && row.get("live"),
        "text-to-speech" => row.get::<&str, _>("auth") == "api" && row.get("tts"),
        _ => false,
    }
}

fn metadata(app: &App, row: &SqliteRow, present: bool) -> Result<Account> {
    let id: String = row.get("id");
    Ok(Account {
        home: credentials::home(app, &id)?,
        id,
        name: row.get("name"),
        revision: row.get::<i64, _>("revision").to_string(),
        ready: present && row.get::<&str, _>("status") == "ready",
        approval_mode: ApprovalMode::read(row)?,
        api_key: None,
    })
}

pub async fn list(app: &App, kind: &str) -> Result<Vec<Account>> {
    let rows = sqlx::query("SELECT id,name,revision,settings_revision,auth,agent,stt,tts,live,status,approval_mode FROM accounts WHERE status='ready' ORDER BY rowid")
        .fetch_all(&app.db)
        .await?;
    let rows: Vec<_> = rows.iter().filter(|row| enabled(row, kind)).collect();
    if rows.is_empty() {
        return Ok(vec![]);
    }
    let ids = credentials::available(app).await?;
    rows.into_iter()
        .map(|row| metadata(app, row, ids.contains(row.get::<&str, _>("id"))))
        .collect()
}

pub(crate) async fn agent_enabled(
    _app: &App,
    db: &mut sqlx::SqliteConnection,
    id: &str,
    revision: &str,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM accounts WHERE id=? AND revision=? AND agent=1 AND status='ready')",
    )
    .bind(id)
    .bind(revision)
    .fetch_one(db)
    .await?)
}

pub async fn get(app: &App, kind: &str, id: &str) -> Result<Account> {
    let _guard = if kind == "agent" {
        Some(MUTATION.lock().await)
    } else {
        None
    };
    let row = sqlx::query("SELECT id,name,revision,settings_revision,auth,agent,stt,tts,live,status,approval_mode FROM accounts WHERE id=? AND status='ready'")
        .bind(id)
        .fetch_optional(&app.db)
        .await?
        .filter(|row| enabled(row, kind))
        .ok_or(UNAVAILABLE)?;
    let mut account = metadata(app, &row, true)?;
    let secret = credentials::read(app, id).await?;
    if kind == "agent" {
        credentials::ensure_home(&account.home).await?;
    }
    if row.get::<&str, _>("auth") == "api" {
        validate_key(&secret)?;
        account.api_key = Some(secret);
    } else {
        credentials::reconcile(app, &account, &secret).await?;
    }
    Ok(account)
}

pub async fn sync_auth(app: &App, id: &str) -> Result<()> {
    let _guard = MUTATION.lock().await;
    if let Some(row) =
        sqlx::query("SELECT id,name,revision,settings_revision,auth,agent,stt,tts,live,status,approval_mode FROM accounts WHERE id=? AND auth='chatgpt' AND status='ready'")
            .bind(id)
            .fetch_optional(&app.db)
            .await?
    {
        let account = metadata(app, &row, true)?;
        credentials::reconcile(app, &account, &credentials::read(app, id).await?).await?;
    }
    Ok(())
}

async fn inventory(_: browser::Admin, State(app): State<App>) -> Reply {
    let rows = sqlx::query("SELECT id,name,revision,settings_revision,auth,agent,stt,tts,live,status,approval_mode FROM accounts ORDER BY rowid")
        .fetch_all(&app.db)
        .await?;
    let ids = if rows
        .iter()
        .any(|row| row.get::<&str, _>("status") == "ready")
    {
        credentials::available(&app).await?
    } else {
        Default::default()
    };
    let mut items = Vec::new();
    for row in rows {
        let item = metadata(&app, &row, ids.contains(row.get::<&str, _>("id")))?;
        items.push(json!({
            "id":item.id, "name":item.name, "revision":row.get::<i64,_>("settings_revision").to_string(),
            "auth":row.get::<&str,_>("auth"),"status":row.get::<&str,_>("status"),
            "ready":item.ready, "agent":enabled(&row, "agent"),"approvalMode":item.approval_mode,
            "stt":enabled(&row,"speech-to-text"),"tts":enabled(&row,"text-to-speech"),
            "live":enabled(&row,"live")
        }));
    }
    Ok(Json(
        json!({"connections":items,"approvalModes":ApprovalMode::ALL}),
    ))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    name: String,
    agent: bool,
    stt: bool,
    tts: bool,
    #[serde(default)]
    live: bool,
    // Missing in legacy backups and older settings clients. Explicit null
    // must not be interpreted as permission to change the current policy.
    #[serde(
        rename = "approvalMode",
        default,
        deserialize_with = "present_mode",
        skip_serializing_if = "Option::is_none"
    )]
    approval_mode: Option<ApprovalMode>,
}

fn present_mode<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<ApprovalMode>, D::Error> {
    ApprovalMode::parse(&String::deserialize(deserializer)?)
        .map(Some)
        .ok_or_else(|| serde::de::Error::custom("invalid approval mode"))
}

impl Settings {
    fn validate(&self, auth: &str) -> Result<&str> {
        let name = self.name.trim();
        if name.is_empty()
            || name.encode_utf16().count() > 160
            || name.chars().any(char::is_control)
            || !matches!(auth, "api" | "chatgpt")
            || (auth != "api" && (self.stt || self.tts || self.live))
        {
            return Err(INVALID);
        }
        Ok(name)
    }
}

fn validate_key(key: &str) -> Result<()> {
    if key.is_empty()
        || key.len() > 4096
        || !key
            .bytes()
            .all(|c| c.is_ascii_graphic() && c != b'{' && c != b'}')
    {
        return Err(INVALID);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Registration {
    settings: Settings,
    auth: String,
    api_key: Option<String>,
}

async fn create(
    _: browser::Admin,
    State(app): State<App>,
    Json(input): Json<Registration>,
) -> Reply {
    let roles = input.settings;
    let name = roles.validate(&input.auth)?;
    match (input.auth.as_str(), input.api_key.as_deref()) {
        ("api", Some(key)) => validate_key(key)?,
        ("chatgpt", None) => {}
        _ => return Err(INVALID),
    }
    let id = Uuid::new_v4().to_string();
    let inserted = sqlx::query(
        "INSERT INTO accounts (id,name,revision,auth,agent,stt,tts,live,approval_mode,status)
        SELECT ?,?,1,?,?,?,?,?,?,'pending' WHERE (SELECT COUNT(*) FROM accounts)<256",
    )
    .bind(&id)
    .bind(name)
    .bind(&input.auth)
    .bind(roles.agent)
    .bind(roles.stt)
    .bind(roles.tts)
    .bind(roles.live)
    .bind(roles.approval_mode.unwrap_or_default().key())
    .execute(&app.db)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(Problem(
            StatusCode::CONFLICT,
            "connection_limit",
            "Достигнут лимит в 256 подключений.",
        ));
    }
    let result = if let Some(key) = input.api_key {
        commit(&app, &id, &key).await.map(|()| Value::Null)
    } else {
        login::start(&app, &id).await
    };
    match result {
        Ok(login) => Ok(Json(json!({"id":id,"login":login}))),
        Err(error) => {
            fail(&app, &id).await?;
            Err(error)
        }
    }
}

async fn commit(app: &App, id: &str, secret: &str) -> Result<()> {
    let _guard = MUTATION.lock().await;
    if !pending(app, id).await? {
        return Err(UNAVAILABLE);
    }
    credentials::write(app, id, secret).await?;
    let mut tx = app.db.begin().await?;
    sqlx::query("UPDATE accounts SET status='ready' WHERE id=? AND status='pending'")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    backup::save(app, tx).await?;
    speech::changed();
    Ok(())
}

async fn pending(app: &App, id: &str) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM accounts WHERE id=? AND status='pending')")
            .bind(id)
            .fetch_one(&app.db)
            .await?,
    )
}

async fn fail(app: &App, id: &str) -> Result<()> {
    let _guard = MUTATION.lock().await;
    sqlx::query("UPDATE accounts SET status='failed' WHERE id=? AND status='pending'")
        .bind(id)
        .execute(&app.db)
        .await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    revision: String,
    settings: Settings,
}

// The credential pinned to a chat is unchanged. Current settings are read
// at run admission, and cannot be changed while any run uses this account.
const EDIT: &str =
    "UPDATE accounts SET name=?, agent=?, stt=?, tts=?, live=?, approval_mode=COALESCE(?,approval_mode),
    settings_revision=settings_revision+1
    WHERE id=? AND settings_revision=? AND status='ready'
    AND NOT EXISTS (SELECT 1 FROM runs WHERE account=accounts.id AND terminal=0)";

async fn update(
    _: browser::Admin,
    State(app): State<App>,
    Path(id): Path<String>,
    Json(input): Json<Revision>,
) -> Reply {
    let auth: String = sqlx::query_scalar("SELECT auth FROM accounts WHERE id=?")
        .bind(&id)
        .fetch_optional(&app.db)
        .await?
        .ok_or(UNAVAILABLE)?;
    let roles = input.settings;
    let name = roles.validate(&auth)?;
    let mut tx = app.db.begin().await?;
    if sqlx::query(EDIT)
        .bind(name)
        .bind(roles.agent)
        .bind(roles.stt)
        .bind(roles.tts)
        .bind(roles.live)
        .bind(roles.approval_mode.map(ApprovalMode::key))
        .bind(id)
        .bind(input.revision)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        != 1
    {
        return Err(BUSY);
    }
    backup::save(&app, tx).await?;
    speech::changed();
    Ok(Json(json!({"ok":true})))
}

const RETIRE: &str = "UPDATE accounts SET status='deleting' WHERE id=? AND settings_revision=?
    AND NOT EXISTS (SELECT 1 FROM runs WHERE account=accounts.id AND terminal=0)";

async fn remove(
    _: browser::Admin,
    State(app): State<App>,
    Path(id): Path<String>,
    Json(input): Json<Value>,
) -> Reply {
    let _guard = MUTATION.lock().await;
    let revision = input["revision"].as_str().ok_or(INVALID)?;
    // A login may have finished during the roundtrip to cancel its code.
    // Never delete a newly connected account without explicit confirmation.
    if input["pendingOnly"] == true && !pending(&app, &id).await? {
        return Ok(Json(json!({"ok":true})));
    }
    let mut tx = app.db.begin().await?;
    if sqlx::query(RETIRE)
        .bind(&id)
        .bind(revision)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        != 1
    {
        return Err(BUSY);
    }
    backup::save(&app, tx).await?;
    speech::changed();
    cleanup(&app, &id).await?;
    Ok(Json(json!({"ok":true})))
}

async fn cleanup(app: &App, id: &str) -> Result<()> {
    credentials::erase(app, id).await?;
    sqlx::query("DELETE FROM accounts WHERE id=? AND status='deleting'")
        .bind(id)
        .execute(&app.db)
        .await?;
    Ok(())
}
