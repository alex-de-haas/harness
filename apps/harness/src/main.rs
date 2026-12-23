pub(crate) mod answer;
mod api;
mod areas;
mod assistant;
mod auth;
mod bridge;
mod decisions;
mod delegation;
mod diagnostics;
mod engine;
mod external;
#[path = "../../../providers/file_changes.rs"]
mod file_changes;
mod inputs;
mod invocation;
mod links;
mod outputs;
mod providers;
mod pulls;
mod recovery;
mod sidebar;
mod steering;
mod tool_history;
mod tools;

use axum::{
    Json, Router,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use std::{
    collections::HashMap,
    env,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Mutex, Notify},
};
use tower_http::{
    services::{ServeDir, ServeFile},
    set_header::SetResponseHeaderLayer,
};
use uuid::Uuid;

const APP_ID: &str = "haas.harness";
type Result<T> = std::result::Result<T, Problem>;
type Reply = Result<Json<Value>>;
#[derive(Debug)]
struct Problem(StatusCode, &'static str);
impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
impl From<sqlx::Error> for Problem {
    fn from(err: sqlx::Error) -> Self {
        if matches!(err, sqlx::Error::RowNotFound) {
            return missing();
        }
        eprintln!(
            "Storage operation failed ({:?})",
            err.as_database_error().map(|e| e.code())
        );
        Self(StatusCode::INTERNAL_SERVER_ERROR, "Ошибка хранилища")
    }
}
impl From<hosty_app::Error> for Problem {
    fn from(err: hosty_app::Error) -> Self {
        match err.status() {
            Some(401) => auth::unauthorized(),
            Some(403) => auth::denied(),
            Some(400 | 404 | 422) => Self(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Провайдер отклонил запрос. Проверьте подключение и модель.",
            ),
            Some(413) => Self(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Слишком большой запрос для провайдера",
            ),
            Some(409) => conflict("Состояние изменилось. Обновите чат."),
            _ => Self(
                StatusCode::BAD_GATEWAY,
                "Нет связи с платформой или провайдером",
            ),
        }
    }
}
fn bad() -> Problem {
    Problem(StatusCode::BAD_REQUEST, "Проверьте параметры запроса")
}
fn conflict(s: &'static str) -> Problem {
    Problem(StatusCode::CONFLICT, s)
}
fn missing() -> Problem {
    Problem(StatusCode::NOT_FOUND, "Запись не найдена")
}
fn ok() -> Reply {
    Ok(Json(json!({"ok":true})))
}
fn id() -> String {
    Uuid::new_v4().to_string()
}
fn now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}
fn read_json(text: &str) -> Result<Value> {
    serde_json::from_str(text)
        .map_err(|_| Problem(StatusCode::INTERNAL_SERVER_ERROR, "Ошибка чтения данных"))
}

#[derive(Clone)]
struct App {
    db: SqlitePool,
    output_dir: PathBuf,
    core: Arc<hosty_app::Client>,
    bridge: bridge::Bridge,
    views: Arc<pulls::Views>,
    public: String,
    credentials: Arc<Mutex<HashMap<String, String>>>,
    launches: external::Grants,
    feeds: Arc<recovery::Feeds>,
    sidebar: Arc<sidebar::Hub>,
    wake: Arc<Notify>,
}
async fn database(file: &Path) -> std::result::Result<SqlitePool, sqlx::Error> {
    let db = SqlitePoolOptions::new()
        .max_connections(6)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(file)
                .create_if_missing(true)
                .foreign_keys(true)
                .busy_timeout(Duration::from_secs(8))
                .journal_mode(SqliteJournalMode::Wal),
        )
        .await?;
    // Replace the decision view atomically, including on existing installations.
    let mut schema = db.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::raw_sql(include_str!("schema.sql"))
        .execute(&mut *schema)
        .await?;
    // Older clients saved an empty default even when only max_runs changed.
    // Seed it once so an explicit clear after the upgrade survives restarts.
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *schema)
        .await?;
    if version == 0 {
        sqlx::query("UPDATE settings SET instructions=? WHERE instructions=''")
            .bind(api::DEFAULT_INSTRUCTIONS)
            .execute(&mut *schema)
            .await?;
        sqlx::query("PRAGMA user_version=1")
            .execute(&mut *schema)
            .await?;
    }
    schema.commit().await?;
    sqlx::raw_sql(include_str!("assistant.sql"))
        .execute(&db)
        .await?;
    for sql in [
        include_str!("inputs.sql"),
        include_str!("tools.sql"),
        include_str!("areas.sql"),
        include_str!("links.sql"),
        include_str!("delegation.sql"),
        include_str!("external/launch/schema.sql"),
        include_str!("external/history/schema.sql"),
        include_str!("external/sessions/schema.sql"),
    ] {
        sqlx::raw_sql(sql).execute(&db).await?;
    }
    diagnostics::initialize(&db).await?;
    Ok(db)
}
fn router(app: App, dist: PathBuf) -> Router {
    let index = ServeFile::new(dist.join("index.html"));
    Router::new()
        .route("/health", get(|| async { Json(json!({"status":"ok"})) }))
        .route("/healthz", get(|| async { StatusCode::OK }))
        .route("/api/config", get(auth::config))
        .route("/api/auth/exchange", post(auth::exchange))
        .route("/api/auth/me", get(auth::me))
        .route("/api/auth/logout", post(auth::logout))
        .merge(assistant::routes())
        .merge(delegation::routes())
        .merge(external::routes())
        .route("/api/diagnostics/mcp", post(diagnostics::mcp))
        .merge(api::routes(app.clone()))
        .layer(axum::extract::DefaultBodyLimit::max(2 * 1024 * 1024))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
        .route_service("/assistant", index.clone())
        .route_service("/assistant/", index)
        .fallback_service(ServeDir::new(dist))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::REFERRER_POLICY,
            HeaderValue::from_static("strict-origin"),
        ))
        .with_state(app)
}
async fn healthcheck(port: u16) -> std::io::Result<()> {
    let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    socket
        .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    let mut reply = [0; 12];
    socket.read_exact(&mut reply).await?;
    if &reply == b"HTTP/1.1 200" {
        Ok(())
    } else {
        Err(std::io::Error::other("unhealthy"))
    }
}
#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let port = env::var("PORT")
        .or_else(|_| env::var("HOSTY_PORT_HTTP"))
        .unwrap_or_else(|_| "8080".into())
        .parse::<u16>()?;
    if env::args().nth(1).as_deref() == Some("healthcheck") {
        return Ok(tokio::time::timeout(Duration::from_secs(3), healthcheck(port)).await??);
    }
    if env::var("HOSTY_APP_ID")? != APP_ID {
        return Err("Expected haas.harness deployment".into());
    }
    let core = Arc::new(hosty_app::Client::from_env().map_err(|_| "Invalid Core configuration")?);
    let public = env::var("HOSTY_CORE_PUBLIC_ORIGIN")?;
    let dir = PathBuf::from(env::var("HOSTY_APP_DATA_DIR").unwrap_or_else(|_| "data".into()));
    std::fs::create_dir_all(&dir)?;
    let sidebar = Arc::new(sidebar::Hub::default());
    let db = sidebar.connect(&dir.join("harness.sqlite3")).await?;
    let output_dir = dir.join("outputs");
    std::fs::create_dir_all(&output_dir)?;
    let app = App {
        db,
        output_dir,
        core,
        bridge: bridge::Bridge::from_env()?,
        views: Default::default(),
        public,
        credentials: Default::default(),
        launches: Default::default(),
        feeds: Default::default(),
        sidebar,
        wake: Default::default(),
    };
    let dist = PathBuf::from(
        env::var("HARNESS_WEB_DIR").unwrap_or_else(|_| "apps/harness/web/dist".into()),
    );
    if !dist.join("index.html").is_file() {
        return Err("Missing web build".into());
    }
    let host = if env::var("HOSTY_RUNTIME_TYPE").as_deref() == Ok("docker") {
        "0.0.0.0"
    } else {
        "127.0.0.1"
    };
    let listener = tokio::net::TcpListener::bind((host, port)).await?;
    let maintenance = app.db.clone();
    tokio::spawn(async move {
        loop {
            if assistant::sweep(&maintenance).await.is_err() {
                eprintln!("Could not expire assistant handoffs");
            }
            if diagnostics::sweep(&maintenance).await.is_err() {
                eprintln!("Could not expire tool excerpts");
            }
            if inputs::sweep(&maintenance).await.is_err() {
                eprintln!("Could not expire staged uploads");
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    tokio::spawn(outputs::serve(app.clone()));
    tokio::spawn(areas::discovery::serve(app.clone()));
    tokio::spawn(engine::serve(app.clone()));
    axum::serve(listener, router(app, dist)).await?;
    Ok(())
}

#[cfg(test)]
mod tests;
