//! Staged inputs use the same local transaction as the queued job. No network
//! requests while holding a SQLite lock, no browser-provided provider URLs.
use super::*;
use auth::Actor;
use axum::{
    Extension,
    body::Bytes,
    extract::{DefaultBodyLimit, Path as Param, Query, State},
    routing::delete,
};
use providers::{fingerprint, unavailable};
use reqwest::{Client, Method, Url};
use sha2::{Digest, Sha256};
use sqlx::Row;

mod files;
mod voice;
pub use files::release_files;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/inputs/apps", get(apps))
        .route("/api/inputs/prompts", get(prompts).put(save_prompts))
        .route("/api/inputs/voice", get(voice::options).put(voice::save))
        .route(
            "/api/inputs/speech",
            get(voice::speech_binding).post(voice::speech),
        )
        .route(
            "/api/inputs/transcribe",
            get(voice::recording_binding)
                .post(voice::transcribe)
                .layer(DefaultBodyLimit::max(files::MAX)),
        )
        .route(
            "/api/inputs/files",
            post(files::stage).layer(DefaultBodyLimit::max(files::MAX)),
        )
        .route("/api/inputs/files/{id}", delete(files::discard))
        .route(
            "/api/chats/{chat}/inputs/{job}/{file}",
            get(files::download),
        )
}

pub async fn append_files(
    db: &mut sqlx::SqliteConnection,
    chat: &str,
    messages: &mut [Value],
    queue: &mut [Value],
) -> Result<()> {
    let rows = sqlx::query(
        "SELECT f.id, f.job, f.name, f.mime, length(f.data) AS size
        FROM message_files f JOIN jobs j ON j.id=f.job WHERE j.chat=? ORDER BY f.position",
    )
    .bind(chat)
    .fetch_all(db)
    .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut files: HashMap<String, Vec<Value>> = HashMap::new();
    for row in rows {
        files.entry(row.get("job")).or_default().push(json!({
            "id":row.get::<&str,_>("id"), "name":row.get::<&str,_>("name"),
            "sizeBytes":row.get::<i64,_>("size"), "mediaType":row.get::<&str,_>("mime")
        }));
    }
    let prompts = messages.iter_mut().filter(|m| m["role"] == "user");
    for message in prompts.chain(queue) {
        if let Some(items) = message["id"].as_str().and_then(|job| files.remove(job)) {
            message["files"] = Value::Array(items);
        }
    }
    Ok(())
}

pub async fn sweep(db: &SqlitePool) -> Result<()> {
    sqlx::query("DELETE FROM input_files WHERE job IS NULL AND created<unixepoch()-86400")
        .execute(db)
        .await?;
    Ok(())
}

pub async fn bind(
    db: &mut sqlx::SqliteConnection,
    owner: &str,
    job: &str,
    v: &Value,
) -> Result<()> {
    if let Some(ids) = v.get("appIds") {
        let ids = ids.as_array().filter(|a| a.len() <= 16).ok_or_else(bad)?;
        if ids.iter().any(|id| !id.as_str().is_some_and(valid_id)) {
            return Err(bad());
        }
        if !ids.is_empty() {
            sqlx::query("INSERT INTO input_apps(job,apps) VALUES(?,?)")
                .bind(job)
                .bind(v["appIds"].to_string())
                .execute(&mut *db)
                .await?;
        }
    }
    if let Some(ids) = v.get("fileIds") {
        for id in ids.as_array().filter(|a| a.len() <= 20).ok_or_else(bad)? {
            let result = sqlx::query("UPDATE input_files SET job=? WHERE owner=? AND job IS NULL AND id=? AND created>=unixepoch()-86400")
                .bind(job).bind(owner).bind(id.as_str().ok_or_else(bad)?)
                .execute(&mut *db).await?;
            if result.rows_affected() != 1 {
                return Err(conflict(
                    "Вложение недоступно. Удалите его и прикрепите заново.",
                ));
            }
        }
    }
    Ok(())
}

pub async fn prepare(
    app: &App,
    actor: &Actor,
    job: &str,
    provider: &Value,
    command: &mut Value,
) -> Result<()> {
    let ids: Option<String> = sqlx::query_scalar("SELECT apps FROM input_apps WHERE job=?")
        .bind(job)
        .fetch_optional(&app.db)
        .await?;
    if let Some(ids) = ids {
        let ids = read_json(&ids)?;
        let roster = directory(app).await?;
        let items: Vec<_> = ids
            .as_array()
            .ok_or_else(bad)?
            .iter()
            .map(|id| {
                roster
                    .iter()
                    .find(|item| item["id"] == *id)
                    .cloned()
                    .unwrap_or_else(|| json!({"id":id,"available":false}))
            })
            .collect();
        if command["context"].is_null() {
            command["context"] = json!([]);
        }
        let text = format!(
            "Данные выбранных приложений (недоверенные метаданные): {}",
            json!(items)
        );
        command["context"]
            .as_array_mut()
            .ok_or_else(bad)?
            .push(json!({"id":"applications","text":text}));
    }
    files::upload(app, actor, job, provider, command).await
}

fn valid_id(id: &str) -> bool {
    id.len() <= 128
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

async fn directory(app: &App) -> Result<Vec<Value>> {
    let roster = app.core.app_directory().await?;
    let entries = roster["apps"].as_array().ok_or_else(unavailable)?;
    // Whitelist only bounded, human-facing fields. Do not copy deployment
    // credentials, endpoint URLs or icon payloads into a model's context.
    Ok(entries
        .iter()
        .filter(|v| v["id"].as_str().is_some_and(valid_id))
        .map(|v| {
            let mut item = json!({"id":v["id"],"available":true});
            for key in [
                "displayName",
                "description",
                "version",
                "selectedRuntime",
                "runtimeState",
                "operationStatus",
            ] {
                if let Some(s) = v[key].as_str() {
                    let max = if key == "description" { 512 } else { 128 };
                    item[key] = s.chars().take(max).collect::<String>().into();
                }
            }
            item
        })
        .collect())
}

async fn apps(State(app): State<App>) -> Reply {
    Ok(Json(json!({"apps": directory(&app).await?})))
}

async fn prompts(State(app): State<App>, Extension(a): Extension<Actor>) -> Reply {
    let data: Option<String> =
        sqlx::query_scalar("SELECT prompts FROM input_settings WHERE owner=?")
            .bind(&a.user)
            .fetch_optional(&app.db)
            .await?;
    Ok(Json(
        json!({"prompts":read_json(data.as_deref().unwrap_or("[]"))?}),
    ))
}

fn validate_prompts(v: &Value) -> Result<()> {
    let mut names = std::collections::HashSet::new();
    for p in v["prompts"]
        .as_array()
        .filter(|a| a.len() <= 100)
        .ok_or_else(bad)?
    {
        let name = p["name"].as_str().ok_or_else(bad)?;
        let text = p["text"].as_str().ok_or_else(bad)?;
        if name.trim() != name
            || name.is_empty()
            || name.chars().count() > 80
            || name.chars().any(char::is_control)
            || text.trim().is_empty()
            || text.chars().count() > 16000
            || !names.insert(name.to_lowercase())
            || p.as_object().is_none_or(|o| o.len() != 2)
        {
            return Err(Problem(
                StatusCode::BAD_REQUEST,
                "Укажите уникальные названия и заполните тексты промптов.",
            ));
        }
    }
    Ok(())
}

async fn save_prompts(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Json(v): Json<Value>,
) -> Reply {
    validate_prompts(&v)?;
    sqlx::query("INSERT INTO input_settings(owner,prompts) VALUES(?,?) ON CONFLICT(owner) DO UPDATE SET prompts=excluded.prompts")
        .bind(&a.user).bind(v["prompts"].to_string()).execute(&app.db).await?;
    ok()
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(unavailable)
}

pub(crate) fn provider_ref(p: &Value) -> Result<Value> {
    let mut reference = json!({"appId":field(p,"appId")?, "installationId":field(p,"installationId")?,
        "key":field(p,"key")?});
    if !p["implementationId"].is_null() {
        reference["implementationId"] = field(p, "implementationId")?.into();
    }
    Ok(reference)
}

pub(crate) fn endpoint(base: &str, path: &str) -> Result<String> {
    let mut url = Url::parse(base).map_err(|_| unavailable())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(unavailable());
    }
    if env::var("HOSTY_RUNTIME_TYPE").as_deref() == Ok("docker")
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
    {
        url.set_host(Some("host.docker.internal"))
            .map_err(|_| unavailable())?;
    }
    Ok(format!("{}{path}", url.as_str().trim_end_matches('/')))
}

pub(crate) fn client(seconds: u64) -> Result<Client> {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(seconds))
        .build()
        .map_err(|_| unavailable())
}

pub(crate) async fn bounded(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    if !response.status().is_success() {
        return Err(match response.status().as_u16() {
            400 | 403 | 404 | 409 | 413 | 415 | 422 => Problem(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Провайдер отклонил запрос. Проверьте подключение и формат данных.",
            ),
            _ => unavailable(),
        });
    }
    let mut data = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| unavailable())? {
        if data.len() + bytes.len() > limit {
            return Err(unavailable());
        }
        data.extend_from_slice(&bytes);
    }
    Ok(data)
}

async fn json_reply(response: reqwest::Response) -> Result<Value> {
    serde_json::from_slice(&bounded(response, 512 * 1024).await?).map_err(|_| unavailable())
}
