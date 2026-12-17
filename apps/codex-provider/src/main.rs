mod accounts;
mod agent;
mod cli;
mod native;
mod speech;

use axum::{
    Json, Router,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub const APP_ID: &str = "haas.codex-provider";
#[derive(Clone)]
pub struct App {
    pub db: SqlitePool,
    pub data: PathBuf,
    pub core: hosty_app::Client,
    pub http: reqwest::Client,
    pub codex: PathBuf,
    installation: String,
    internal: String,
    token: String,
    active: Arc<agent::Runtime>,
}

#[derive(Debug, Clone, Copy)]
pub struct Problem(pub StatusCode, pub &'static str, pub &'static str);
pub type Result<T> = std::result::Result<T, Problem>;
pub type Reply = Result<Json<Value>>;
impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        (self.0,Json(json!({"error":{"code":self.1,"message":self.2,"retryable":self.0.is_server_error()}}))).into_response()
    }
}
macro_rules! convert {
    ($t:ty,$status:ident,$code:literal,$msg:literal) => {
        impl From<$t> for Problem {
            fn from(_: $t) -> Self {
                Self(StatusCode::$status, $code, $msg)
            }
        }
    };
}
convert!(
    sqlx::Error,
    INTERNAL_SERVER_ERROR,
    "storage_error",
    "Не удалось сохранить состояние провайдера."
);
convert!(
    hosty_app::Error,
    BAD_GATEWAY,
    "core_unavailable",
    "Ошибка связи с Core."
);
convert!(
    reqwest::Error,
    BAD_GATEWAY,
    "upstream_unavailable",
    "Сервис временно недоступен."
);
convert!(
    std::io::Error,
    INTERNAL_SERVER_ERROR,
    "runtime_error",
    "Ошибка локального процесса или файловой системы."
);
convert!(
    serde_json::Error,
    BAD_REQUEST,
    "invalid_request",
    "Некорректный JSON."
);

impl App {
    async fn open(
        data: &Path,
        origin: &str,
        token: &str,
        installation: String,
        codex: PathBuf,
    ) -> Result<Self> {
        let core = hosty_app::Client::new(origin, APP_ID, token)?;
        let db = SqlitePoolOptions::new()
            .max_connections(6)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(data.join("codex.sqlite"))
                    .create_if_missing(true)
                    .journal_mode(SqliteJournalMode::Wal)
                    .busy_timeout(Duration::from_secs(8)),
            )
            .await?;
        let app = Self {
            data: data.to_owned(),
            codex,
            db,
            installation,
            core,
            http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(8))
                .timeout(Duration::from_secs(310))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            internal: format!(
                "{}/api/internal/apps/{APP_ID}",
                origin.trim_end_matches('/')
            ),
            token: token.into(),
            active: Arc::default(),
        };
        agent::init(&app).await?;
        accounts::init(&app).await?;
        Ok(app)
    }
    pub fn internal_request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.internal))
            .bearer_auth(&self.token)
    }
    pub async fn service(&self, path: &str, body: &Value) -> Result<Value> {
        let seconds = match path {
            "/agent/mcp/ask" | "/agent/mcp/dispatch" => 135,
            "/agent/workflow" => 180,
            _ => 12,
        };
        let r = self
            .internal_request(reqwest::Method::POST, path)
            .timeout(Duration::from_secs(seconds))
            .json(body)
            .send()
            .await?;
        if !r.status().is_success() {
            return Err(Problem(
                r.status(),
                "core_rejected",
                "Core отклонил запрос.",
            ));
        }
        Ok(r.json().await?)
    }
}
fn routes(app: App) -> Router {
    Router::new()
        .route(
            "/health",
            get(|| async { Json(json!({"ok":true,"version":env!("CARGO_PKG_VERSION")})) }),
        )
        .merge(agent::routes())
        .merge(accounts::routes())
        .merge(speech::routes())
        .with_state(app)
}
#[cfg(test)]
async fn test_app(data: &Path, origin: &str) -> App {
    App::open(
        data,
        origin,
        "service",
        "installation".into(),
        "codex".into(),
    )
    .await
    .unwrap()
}
#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    use std::{env, fs};
    if env::var("HOSTY_APP_ID")? != APP_ID {
        return Err("Unexpected provider identity".into());
    }
    let data = PathBuf::from(env::var("HOSTY_APP_DATA_DIR")?);
    fs::create_dir_all(&data)?;
    let data = data.canonicalize()?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data.join(".provider.lock"))?;
    lock.try_lock()?;
    let command = env::var_os("HAAS_CODEX_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| "codex".into());
    let codex = cli::check(&command, &data, Duration::from_secs(8))
        .await
        .map_err(|p| p.2)?;
    let app = App::open(
        &data,
        &env::var("HOSTY_CORE_ORIGIN")?,
        &env::var("HOSTY_APP_SERVICE_TOKEN")?,
        env::var("HOSTY_APP_INSTALLATION_ID")?,
        codex,
    )
    .await
    .map_err(|p| p.1)?;
    let port = env::var("PORT")
        .unwrap_or_else(|_| "3597".into())
        .parse::<u16>()?;
    let socket = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    tokio::spawn(speech::run_catalog(app.clone()));
    tokio::spawn(agent::cleanup(app.clone()));
    axum::serve(socket, routes(app)).await?;
    Ok(())
}
