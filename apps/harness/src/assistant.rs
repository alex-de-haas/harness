//! Assistant v1. A handoff can publish a draft, never a run.
use super::{App, Problem, id, invocation, now, providers};
use axum::{
    Json, Router,
    extract::{FromRequestParts, Path, State, rejection::JsonRejection},
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool, sqlite::SqliteRow};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

const DAY: i64 = 86_400_000;
const REPLAY: i64 = 30 * DAY;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/assistant/v1/handoffs", post(prepare))
        .route(
            "/api/assistant/v1/handoffs/{id}",
            get(status).delete(cancel),
        )
        .route("/api/assistant/v1/handoffs/{id}/finalize", post(finalize))
        .route(
            "/api/assistant/v1/handoffs/{id}/attachments/{file}",
            put(upload),
        )
}

// This interface returns SDK errors even when the JSON extractor rejects the body.
#[derive(Debug)]
struct Fault(StatusCode, &'static str, &'static str);
type Result<T> = std::result::Result<T, Fault>;
type Body = std::result::Result<Json<Value>, JsonRejection>;
type Reply = Result<Json<Value>>;

impl IntoResponse for Fault {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"code":self.1,"message":self.2}))).into_response()
    }
}
impl From<Problem> for Fault {
    fn from(error: Problem) -> Self {
        match error.0 {
            StatusCode::UNAUTHORIZED => Self(error.0, "unauthorized", error.1),
            StatusCode::FORBIDDEN => Self(error.0, "access_denied", error.1),
            _ => Self(
                StatusCode::SERVICE_UNAVAILABLE,
                "assistant_unavailable",
                error.1,
            ),
        }
    }
}
impl From<sqlx::Error> for Fault {
    fn from(error: sqlx::Error) -> Self {
        Problem::from(error).into()
    }
}
fn invalid(code: &'static str, message: &'static str) -> Fault {
    Fault(StatusCode::BAD_REQUEST, code, message)
}
fn input(body: Body) -> Result<Value> {
    match body {
        Ok(Json(value)) if value.is_object() => Ok(value),
        Err(error) if error.status() == StatusCode::PAYLOAD_TOO_LARGE => Err(Fault(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "Request body is too large.",
        )),
        _ => Err(invalid("invalid_input", "Expected a JSON object.")),
    }
}

struct Caller {
    owner: String,
    caller: String,
    installation: String,
}
impl FromRequestParts<App> for Caller {
    type Rejection = Fault;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self> {
        let identity = invocation::verify(app, &parts.headers).await?;
        let required = |key: &str| {
            identity[key]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .ok_or(Fault(
                    StatusCode::FORBIDDEN,
                    "access_denied",
                    "A caller installation and user are required.",
                ))
        };
        Ok(Self {
            owner: required("userId")?,
            caller: required("callerAppId")?,
            installation: required("callerInstallation")?,
        })
    }
}

fn clock() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}
fn timestamp(ms: i64) -> String {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .expect("server timestamp")
        .format(&Rfc3339)
        .expect("UTC")
}

struct Draft {
    request: String,
    issued: i64,
    prompt: String,
    apps: Vec<String>,
    hash: String,
}

impl Draft {
    fn parse(data: Value) -> Result<Self> {
        let raw = data["requestId"].as_str().unwrap_or_default();
        let uuid = Uuid::parse_str(raw)
            .ok()
            .filter(|id| {
                raw.len() == 36
                    && id.get_version_num() == 7
                    && id.get_variant() == uuid::Variant::RFC4122
            })
            .ok_or(invalid(
                "request_id_invalid",
                "A UUIDv7 requestId is required.",
            ))?;
        let prompt = data["prompt"]
            .as_str()
            .ok_or(invalid("prompt_invalid", "Expected a text prompt."))?;
        if prompt.len() > 48 * 1024 {
            return Err(Fault(
                StatusCode::PAYLOAD_TOO_LARGE,
                "prompt_invalid",
                "Prompt exceeds 48 KiB.",
            ));
        }
        let app_error = || invalid("app_ids_invalid", "Expected at most 16 valid app IDs.");
        let ids = data["appIds"]
            .as_array()
            .filter(|ids| ids.len() <= 16)
            .ok_or_else(app_error)?;
        let mut apps = Vec::with_capacity(ids.len());
        for value in ids {
            let name = value.as_str().ok_or_else(app_error)?;
            if !(1..=128).contains(&name.len())
                || !name.as_bytes()[0].is_ascii_alphanumeric()
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            {
                return Err(app_error());
            }
            apps.push(name.to_owned());
        }
        apps.sort_unstable();
        apps.dedup();
        let hash = providers::fingerprint(&json!([prompt, apps]));
        Ok(Self {
            request: uuid.to_string(),
            issued: (uuid.as_u128() >> 80) as i64,
            prompt: prompt.to_owned(),
            apps,
            hash,
        })
    }

    fn check_age(&self, ms: i64) -> Result<()> {
        if self.issued < ms - DAY {
            return Err(Fault(
                StatusCode::GONE,
                "request_expired",
                "This request ID is too old.",
            ));
        }
        if self.issued > ms + 300_000 {
            return Err(invalid(
                "request_clock_skew",
                "Request time is more than five minutes ahead.",
            ));
        }
        Ok(())
    }

    async fn existing(&self, db: &SqlitePool, actor: &Caller) -> Result<Option<String>> {
        let row = sqlx::query_as::<_, (String, String)>(
            "SELECT id,fingerprint FROM assistant_handoffs
             WHERE owner=? AND caller=? AND installation=? AND request_id=?",
        )
        .bind(&actor.owner)
        .bind(&actor.caller)
        .bind(&actor.installation)
        .bind(&self.request)
        .fetch_optional(db)
        .await?;
        match row {
            Some((_, hash)) if hash != self.hash => Err(Fault(
                StatusCode::CONFLICT,
                "request_conflict",
                "This request ID already has different input.",
            )),
            Some((key, _)) => Ok(Some(key)),
            None => Ok(None),
        }
    }

    async fn reserve(
        &self,
        db: &SqlitePool,
        actor: &Caller,
        ms: i64,
    ) -> Result<(StatusCode, String)> {
        let key = id();
        let inserted = sqlx::query(
            "INSERT INTO assistant_handoffs
             (id,owner,caller,installation,request_id,fingerprint,created_ms,state,prompt,app_ids)
             VALUES(?,?,?,?,?,?,?,'pending',?,?)
             ON CONFLICT(owner,caller,installation,request_id) DO NOTHING",
        )
        .bind(&key)
        .bind(&actor.owner)
        .bind(&actor.caller)
        .bind(&actor.installation)
        .bind(&self.request)
        .bind(&self.hash)
        .bind(ms)
        .bind(&self.prompt)
        .bind(json!(self.apps).to_string())
        .execute(db)
        .await?;
        if inserted.rows_affected() == 1 {
            Ok((StatusCode::CREATED, key))
        } else {
            // Another caller retry won while we checked the app directory.
            let previous = self.existing(db, actor).await?.ok_or_else(missing)?;
            Ok((StatusCode::OK, previous))
        }
    }
}

async fn validate_apps(app: &App, ids: &[String]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let directory = invocation::available_apps(app).await?;
    let apps = directory["apps"].as_array().ok_or(Fault(
        StatusCode::SERVICE_UNAVAILABLE,
        "app_context_unavailable",
        "App directory is unavailable.",
    ))?;
    if ids
        .iter()
        .any(|id| !apps.iter().any(|entry| entry["id"].as_str() == Some(id)))
    {
        return Err(Fault(
            StatusCode::UNPROCESSABLE_ENTITY,
            "app_not_available",
            "An app is no longer available.",
        ));
    }
    Ok(())
}

async fn prepare(
    State(app): State<App>,
    actor: Caller,
    body: Body,
) -> Result<(StatusCode, Json<Value>)> {
    let draft = Draft::parse(input(body)?)?;
    // Retries still work when the original ID has aged out or the app was removed.
    let (code, key) = if let Some(key) = draft.existing(&app.db, &actor).await? {
        (StatusCode::OK, key)
    } else {
        draft.check_age(clock())?;
        validate_apps(&app, &draft.apps).await?;
        draft.reserve(&app.db, &actor, clock()).await?
    };
    Ok((code, apply(&app.db, &actor, &key, Action::Read).await?))
}

fn missing() -> Fault {
    Fault(
        StatusCode::NOT_FOUND,
        "handoff_not_found",
        "Handoff not found.",
    )
}

async fn owned<'a>(
    db: impl sqlx::Executor<'a, Database = sqlx::Sqlite>,
    actor: &Caller,
    key: &str,
) -> Result<SqliteRow> {
    sqlx::query(
        "SELECT * FROM assistant_handoffs WHERE id=? AND owner=? AND caller=? AND installation=?",
    )
    .bind(key)
    .bind(&actor.owner)
    .bind(&actor.caller)
    .bind(&actor.installation)
    .fetch_optional(db)
    .await?
    .ok_or_else(missing)
}

async fn status(State(app): State<App>, actor: Caller, Path(key): Path<String>) -> Reply {
    apply(&app.db, &actor, &key, Action::Read).await
}

async fn cancel(State(app): State<App>, actor: Caller, Path(key): Path<String>) -> Reply {
    apply(&app.db, &actor, &key, Action::Cancel).await
}

async fn upload(
    State(app): State<App>,
    actor: Caller,
    Path((key, _)): Path<(String, String)>,
) -> Reply {
    apply(&app.db, &actor, &key, Action::Files).await
}

async fn finalize(
    State(app): State<App>,
    actor: Caller,
    Path(key): Path<String>,
    body: Body,
) -> Reply {
    let data = input(body)?;
    let attachments = data["attachmentIds"].as_array().ok_or(invalid(
        "attachments_invalid",
        "An attachmentIds array is required.",
    ))?;
    if !attachments.is_empty() {
        return apply(&app.db, &actor, &key, Action::Files).await;
    }
    // Never hold the SQLite write lock across a Core call. The payload cannot
    // change, but cancellation, expiry and deletion must be checked again.
    let row = owned(&app.db, &actor, &key).await?;
    if row.get::<&str, _>("state") == "pending" && clock() < row.get::<i64, _>("created_ms") + DAY {
        let ids: Vec<String> = serde_json::from_str(row.get("app_ids")).map_err(|_| {
            Fault(
                StatusCode::INTERNAL_SERVER_ERROR,
                "invalid_draft",
                "Cannot read draft.",
            )
        })?;
        validate_apps(&app, &ids).await?;
    }
    apply(&app.db, &actor, &key, Action::Finalize).await
}

enum Action {
    Read,
    Cancel,
    Finalize,
    Files,
}

async fn apply(db: &SqlitePool, actor: &Caller, key: &str, action: Action) -> Reply {
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let row = owned(&mut *tx, actor, key).await?;
    let created: i64 = row.get("created_ms");
    let mut state: &str = row.get("state");
    if state == "finalized" && row.get::<Option<&str>, _>("chat").is_none() {
        return Err(Fault(
            StatusCode::GONE,
            "conversation_deleted",
            "The conversation was deleted.",
        ));
    }
    if state == "pending" && clock() >= created + DAY {
        state = "expired";
    }
    match (state, &action) {
        ("finalized", Action::Cancel) => {
            return Err(Fault(
                StatusCode::CONFLICT,
                "handoff_finalized",
                "A finalized handoff cannot be cancelled.",
            ));
        }
        ("pending", Action::Cancel) => state = "cancelled",
        ("pending", Action::Finalize) => {
            let prompt: &str = row.get("prompt");
            let title = prompt
                .trim()
                .lines()
                .next()
                .unwrap_or("Новый чат")
                .chars()
                .take(72)
                .collect::<String>();
            let selection = json!({"connectionId":"","model":"","profileId":null,"effort":null});
            sqlx::query("INSERT INTO chats(id,owner,title,selection,updated) VALUES(?,?,?,?,?)")
                .bind(key)
                .bind(&actor.owner)
                .bind(title)
                .bind(selection.to_string())
                .bind(now())
                .execute(&mut *tx)
                .await?;
            sqlx::query("INSERT INTO assistant_drafts(chat,prompt,app_ids) VALUES(?,?,?)")
                .bind(key)
                .bind(prompt)
                .bind(row.get::<&str, _>("app_ids"))
                .execute(&mut *tx)
                .await?;
            state = "finalized";
        }
        _ => {}
    }
    if state != row.get::<&str, _>("state") {
        sqlx::query(
            "UPDATE assistant_handoffs SET state=?,prompt=NULL,app_ids=NULL,chat=? WHERE id=?",
        )
        .bind(state)
        .bind((state == "finalized").then_some(key))
        .bind(key)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    if matches!(state, "expired" | "cancelled")
        && matches!(action, Action::Finalize | Action::Files)
    {
        return Err(Fault(
            StatusCode::GONE,
            "handoff_closed",
            "This handoff is closed.",
        ));
    }
    if matches!(action, Action::Files) {
        return Err(Fault(
            StatusCode::UNPROCESSABLE_ENTITY,
            "capability_unsupported",
            "Attachments are unavailable.",
        ));
    }
    let mut result = json!({
        "handoffId":key,"conversationId":key,"requestId":row.get::<&str,_>("request_id"),
        "state":state,"createdAt":timestamp(created),"expiresAt":timestamp(created + DAY),
        "replayUntil":timestamp(created + REPLAY),"attachments":[],
        "limits":{"maxFileBytes":0,"maxFiles":0,"maxTotalBytes":0}
    });
    if state == "finalized" {
        result["result"] = json!({
            "conversationId":key,"disposition":"draft",
            "open":{"endpoint":"http","panelId":"assistant","path":format!("/assistant?chat={key}")}
        });
    }
    Ok(Json(result))
}

pub async fn sweep(db: &SqlitePool) -> super::Result<()> {
    let ms = clock();
    sqlx::query(
        "UPDATE assistant_handoffs SET state='expired',prompt=NULL,app_ids=NULL
                 WHERE state='pending' AND created_ms<=?",
    )
    .bind(ms - DAY)
    .execute(db)
    .await?;
    sqlx::query("DELETE FROM assistant_handoffs WHERE chat IS NULL AND created_ms<?")
        .bind(ms - REPLAY)
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
#[path = "assistant_tests.rs"]
mod tests;
