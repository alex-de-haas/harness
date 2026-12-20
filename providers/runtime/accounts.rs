//! Durable connection metadata is the settings-only backup. Secrets live in Core.
use crate::{APP_ID, App, Problem, Reply, Result};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::{get as route_get, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use tokio::{fs, io::AsyncWriteExt, sync::Mutex};
use uuid::Uuid;

#[path = "../agent/browser.rs"]
mod browser;
#[path = "../agent/vault.rs"]
mod credentials;

use crate::OLLAMA;
const COOKIE: &str = if OLLAMA {
    "haas_ollama_session="
} else {
    "haas_claude_session="
};
const REQUEST_HEADER: &str = "x-provider-request";
const INVALID: Problem = Problem(
    StatusCode::BAD_REQUEST,
    "invalid_connection",
    "Проверьте параметры подключения.",
);
const UNAVAILABLE: Problem = Problem(
    StatusCode::CONFLICT,
    "connection_unavailable",
    "Подключение недоступно. Обновите список.",
);
const BUSY: Problem = Problem(
    StatusCode::CONFLICT,
    "connection_busy",
    "Дождитесь завершения активных запусков.",
);
pub(crate) static MUTATION: Mutex<()> = Mutex::const_new(());

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    #[default]
    User,
    FullAccess,
}

pub struct Account {
    pub id: String,
    pub name: String,
    pub revision: String,
    pub ready: bool,
    pub home: PathBuf,
    pub auth: String,
    pub endpoint: String,
    pub api_key: Option<String>,
    pub approval_mode: ApprovalMode,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    id: String,
    name: String,
    revision: u32,
    auth: String,
    endpoint: String,
    approval_mode: ApprovalMode,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    version: u32,
    connections: Vec<Entry>,
}

fn endpoint(input: &str, secret: bool) -> Result<String> {
    let url = reqwest::Url::parse(input.trim()).map_err(|_| INVALID)?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
        || url.host_str().is_none()
        || !matches!(url.scheme(), "http" | "https")
        || input.len() > 512
    {
        return Err(INVALID);
    }
    let local = url.host_str().is_some_and(|s| {
        s == "localhost"
            || s.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if secret && url.scheme() != "https" && !local {
        return Err(INVALID);
    }
    Ok(url.origin().ascii_serialization())
}
impl Entry {
    fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty()
            || self.name.len() > 128
            || self.name.chars().any(char::is_control)
            || self.revision == 0
            || !Uuid::parse_str(&self.id).is_ok_and(|v| v.to_string() == self.id)
        {
            return Err(INVALID);
        }
        let valid = if OLLAMA {
            matches!(self.auth.as_str(), "none" | "api-key")
                && self.approval_mode == ApprovalMode::User
                && endpoint(&self.endpoint, self.auth != "none")? == self.endpoint
        } else {
            matches!(self.auth.as_str(), "claude-token" | "api-key") && self.endpoint.is_empty()
        };
        if !valid {
            return Err(INVALID);
        }
        Ok(())
    }
    fn account(self, app: &App, ready: bool) -> Result<Account> {
        Ok(Account {
            home: credentials::home(app, &self.id)?,
            id: self.id,
            name: self.name,
            revision: self.revision.to_string(),
            auth: self.auth,
            endpoint: self.endpoint,
            approval_mode: self.approval_mode,
            ready,
            api_key: None,
        })
    }
}
async fn load(app: &App) -> Result<Inventory> {
    let path = app.data.join("connections.json");
    let meta = fs::symlink_metadata(&path).await?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return Err(INVALID);
    }
    let inv: Inventory = serde_json::from_slice(&fs::read(path).await?)?;
    if inv.version != 1 || inv.connections.len() > 256 {
        return Err(INVALID);
    }
    let mut ids = std::collections::HashSet::new();
    for row in &inv.connections {
        row.validate()?;
        if !ids.insert(&row.id) {
            return Err(INVALID);
        }
    }
    Ok(inv)
}
async fn save(app: &App, inv: &Inventory) -> Result<()> {
    let temp = app.data.join(format!(".connections-{}", Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.write(true).create_new(true).open(&temp).await?;
    file.write_all(&serde_json::to_vec(inv)?).await?;
    file.sync_all().await?;
    drop(file);
    fs::rename(&temp, app.data.join("connections.json")).await?;
    Ok(())
}
pub async fn init(app: &App) -> Result<()> {
    if fs::try_exists(app.data.join("connections.json")).await? {
        load(app).await?;
        return Ok(());
    }
    let mut connections = Vec::new();
    if OLLAMA {
        connections.push(Entry {
            id: Uuid::new_v4().to_string(),
            name: "Ollama".into(),
            auth: "none".into(),
            endpoint: "http://127.0.0.1:11434".into(),
            revision: 1,
            approval_mode: ApprovalMode::User,
        });
    }
    save(
        app,
        &Inventory {
            version: 1,
            connections,
        },
    )
    .await
}
pub async fn list(app: &App, _kind: &str) -> Result<Vec<Account>> {
    let inv = load(app).await?;
    let available = if inv.connections.iter().any(|e| e.auth != "none") {
        credentials::available(app).await?
    } else {
        Default::default()
    };
    inv.connections
        .into_iter()
        .map(|row| {
            let ready = row.auth == "none" || available.contains(&row.id);
            row.account(app, ready)
        })
        .collect()
}
pub(crate) async fn agent_enabled(
    app: &App,
    _db: &mut sqlx::SqliteConnection,
    id: &str,
    revision: &str,
) -> Result<bool> {
    Ok(load(app)
        .await?
        .connections
        .iter()
        .any(|row| row.id == id && row.revision.to_string() == revision))
}

pub async fn get(app: &App, _kind: &str, id: &str) -> Result<Account> {
    let _guard = MUTATION.lock().await;
    let row = load(app)
        .await?
        .connections
        .into_iter()
        .find(|r| r.id == id)
        .ok_or(UNAVAILABLE)?;
    let mut a = row.account(app, true)?;
    if a.auth != "none" {
        a.api_key = Some(credentials::read(app, id).await?)
    }
    credentials::ensure_home(&a.home).await?;
    Ok(a)
}
pub async fn sync_auth(_: &App, _: &str) -> Result<()> {
    Ok(())
}
pub fn routes() -> Router<App> {
    Router::new()
        .merge(browser::routes())
        .route("/api/connections", route_get(inventory).post(create))
        .route("/api/connections/{id}", put(update).delete(remove))
        .layer(DefaultBodyLimit::max(20 * 1024))
        .layer(axum::middleware::from_fn(browser::no_store))
}
async fn inventory(_: browser::Admin, State(app): State<App>) -> Reply {
    let rows = list(&app, "agent")
        .await?
        .into_iter()
        .map(|a| {
            json!({"id":a.id,"name":a.name,"ready":a.ready,"revision":a.revision,
      "auth":a.auth,"endpoint":a.endpoint,"approvalMode":a.approval_mode})
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({"appId":APP_ID,"connections":rows})))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Registration {
    name: String,
    auth: String,
    #[serde(default)]
    endpoint: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    approval_mode: ApprovalMode,
    #[serde(default)]
    confirm_full_access: bool,
}
async fn create(
    _: browser::Admin,
    State(app): State<App>,
    Json(data): Json<Registration>,
) -> Reply {
    let _guard = MUTATION.lock().await;
    let mut inv = load(&app).await?;
    if inv.connections.len() >= 256
        || data.approval_mode == ApprovalMode::FullAccess && !data.confirm_full_access
    {
        return Err(INVALID);
    }
    let secret = data
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    if secret.is_some_and(|v| v.len() > 16000 || !v.bytes().all(|b| b.is_ascii_graphic()))
        || (data.auth == "none") != secret.is_none()
    {
        return Err(INVALID);
    }
    let id = Uuid::new_v4().to_string();
    let row = Entry {
        id: id.clone(),
        revision: 1,
        name: data.name.trim().to_owned(),
        auth: data.auth,
        approval_mode: data.approval_mode,
        endpoint: if OLLAMA {
            endpoint(&data.endpoint, secret.is_some())?
        } else {
            data.endpoint
        },
    };
    row.validate()?;
    if let Some(key) = secret {
        credentials::write(&app, &id, key).await?
    }
    inv.connections.push(row);
    if let Err(e) = save(&app, &inv).await {
        if secret.is_some() {
            let _ = credentials::erase(&app, &id).await;
        }
        return Err(e);
    }
    Ok(Json(json!({"id":id})))
}
#[cfg(test)]
#[path = "account_tests.rs"]
mod tests;
const CSS: &str = include_str!("settings.css");
const JS: &str = include_str!("settings.js");
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Change {
    revision: String,
    name: String,
    approval_mode: ApprovalMode,
    #[serde(default)]
    confirm_full_access: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    revision: String,
}
async fn editable(app: &App, id: &str, revision: &str) -> Result<(Inventory, usize)> {
    let inv = load(app).await?;
    let idx = inv
        .connections
        .iter()
        .position(|v| v.id == id && v.revision.to_string() == revision)
        .ok_or(UNAVAILABLE)?;
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE terminal=0 AND account=?)",
    )
    .bind(id)
    .fetch_one(&app.db)
    .await?
    {
        return Err(BUSY);
    }
    Ok((inv, idx))
}
async fn update(
    _: browser::Admin,
    State(app): State<App>,
    Path(id): Path<String>,
    Json(data): Json<Change>,
) -> Reply {
    let _guard = MUTATION.lock().await;
    let (mut inv, i) = editable(&app, &id, &data.revision).await?;
    let row = &mut inv.connections[i];
    if data.approval_mode == ApprovalMode::FullAccess
        && row.approval_mode != data.approval_mode
        && !data.confirm_full_access
    {
        return Err(INVALID);
    }
    row.name = data.name.trim().to_owned();
    row.approval_mode = data.approval_mode;
    row.revision = row.revision.checked_add(1).ok_or(INVALID)?;
    row.validate()?;
    save(&app, &inv).await?;
    Ok(Json(json!({"id":id})))
}
async fn remove(
    _: browser::Admin,
    State(app): State<App>,
    Path(id): Path<String>,
    Json(data): Json<Revision>,
) -> Reply {
    let _guard = MUTATION.lock().await;
    let (mut inv, i) = editable(&app, &id, &data.revision).await?;
    inv.connections.remove(i);
    credentials::erase(&app, &id).await?;
    save(&app, &inv).await?;
    Ok(Json(json!({"id":id})))
}
