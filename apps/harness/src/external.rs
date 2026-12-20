//! Core-facing provider interfaces. Every request is scoped to an exact path,
//! method, body, principal and installation. Browser sessions are never accepted.
use crate::{APP_ID, App, Problem, delegation};
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use reqwest::Method;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Row;

mod attachments;
mod grants;
mod history;
mod launch;
pub(crate) use launch::continuation::check_continuation;
pub(crate) use launch::profile_connections;
mod sessions;
pub(crate) use grants::{Grants, expire_unsent, invalidate, pending, release_due, token};
pub(crate) use sessions::record_observation;

const LIMIT: usize = 1024 * 1024;
const HISTORY: &str = "conversation-history";
const SESSIONS: &str = "agent-sessions";
type Result<T> = std::result::Result<T, Fault>;

#[derive(Debug)]
struct Fault(StatusCode, &'static str, &'static str);
fn invalid() -> Fault {
    Fault(
        StatusCode::BAD_REQUEST,
        "invalid_input",
        "Check the requested operation and its arguments.",
    )
}
fn missing() -> Fault {
    Fault(
        StatusCode::NOT_FOUND,
        "not_found",
        "The requested resource is unavailable.",
    )
}
fn denied() -> Fault {
    Fault(
        StatusCode::FORBIDDEN,
        "permission_denied",
        "The caller is not allowed to perform this operation.",
    )
}
fn unauthorized() -> Fault {
    Fault(
        StatusCode::UNAUTHORIZED,
        "token_invalid",
        "A current, operation-specific Core credential is required.",
    )
}
fn unavailable() -> Fault {
    Fault(
        StatusCode::SERVICE_UNAVAILABLE,
        "provider_unavailable",
        "Harness could not complete this request.",
    )
}
fn conflict() -> Fault {
    Fault(
        StatusCode::CONFLICT,
        "conflict",
        "The state or request has changed. Refresh before retrying.",
    )
}
fn budget() -> Fault {
    Fault(
        StatusCode::TOO_MANY_REQUESTS,
        "budget_exceeded",
        "Use a smaller page or range.",
    )
}
impl From<sqlx::Error> for Fault {
    fn from(error: sqlx::Error) -> Self {
        if matches!(error, sqlx::Error::RowNotFound) {
            missing()
        } else {
            unavailable()
        }
    }
}
impl From<Problem> for Fault {
    fn from(error: Problem) -> Self {
        match error.0 {
            StatusCode::UNAUTHORIZED => unauthorized(),
            StatusCode::FORBIDDEN => denied(),
            StatusCode::NOT_FOUND => missing(),
            StatusCode::CONFLICT => conflict(),
            StatusCode::BAD_REQUEST => invalid(),
            StatusCode::TOO_MANY_REQUESTS => budget(),
            _ => unavailable(),
        }
    }
}
impl IntoResponse for Fault {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":{"code":self.1,"message":self.2,"retryable":self.0.is_server_error()}}))).into_response()
    }
}

// A parked next-turn question releases its worker slot as "succeeded".
// Like the inbox, use open_decisions: dismissing or queuing an answer
// can hide the last pending question without changing the provider snapshot.
fn waiting_for_input(stored: &str, observed: Option<&str>, question_open: bool) -> bool {
    observed == Some("waiting_for_input")
        && (stored == "running" || (stored == "succeeded" && question_open))
}

fn same_provider(a: &Value, b: &Value) -> bool {
    ["appId", "installationId", "key"]
        .iter()
        .all(|key| a[*key].is_string() && a[*key] == b[*key])
        && a["implementationId"] == b["implementationId"]
}

struct Caller {
    user: String,
    provider: Value,
    actor: Value,
    token: String,
    check: Value,
}

impl Caller {
    async fn authorize(
        app: &App,
        headers: &HeaderMap,
        kind: &str,
        method: &Method,
        path: &str,
        op: &str,
        bytes: &[u8],
    ) -> Result<Self> {
        if headers.contains_key(header::COOKIE)
            || headers.get_all(header::AUTHORIZATION).iter().count() != 1
        {
            return Err(unauthorized());
        }
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .filter(|v| {
                v.starts_with("hosty_provider.2.")
                    && v.len() <= 32768
                    && !v.contains(char::is_whitespace)
            })
            .ok_or_else(unauthorized)?;
        let check = json!({"kind":kind,"key":"default","operation":op,"token":token,
            "method":method.as_str(),"path":path,"bodyHash":format!("{:x}",Sha256::digest(bytes))});
        let actor = app
            .bridge
            .service(Method::POST, "/provider/introspect-v2", Some(&check))
            .await?;
        if actor["version"] != 2
            || actor["kind"] != kind
            || actor["key"] != "default"
            || actor["operation"] != op
            || !actor["implementationId"].is_null()
            || !actor["resourceIds"].is_array()
            || actor["hostRole"] != "host.admin"
            || !actor["principalId"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
        {
            return Err(denied());
        }
        let user = actor["userId"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(denied)?
            .to_owned();
        let installation = delegation::installation().ok_or_else(unavailable)?;
        let provider = json!({"appId":APP_ID,"installationId":installation,"key":"default"});
        Ok(Self {
            user,
            provider,
            actor,
            token: token.to_owned(),
            check,
        })
    }

    async fn revalidate(&self, app: &App) -> Result<()> {
        let fresh = app
            .bridge
            .service(Method::POST, "/provider/introspect-v2", Some(&self.check))
            .await?;
        if self.actor != fresh {
            return Err(denied());
        }
        Ok(())
    }
}

pub(crate) fn routes() -> Router<App> {
    let mut routes = Router::new().route("/api/history/v1/capabilities", get(dispatch));
    for path in [
        "conversations/query",
        "conversations/get",
        "entries/query",
        "entries/get",
        "search",
        "attachments/resolve",
        "attachments/content",
    ] {
        routes = routes.route(&format!("/api/history/v1/{path}"), post(dispatch));
    }
    for path in [
        "profiles/list",
        "launch/options",
        "sessions/start",
        "sessions/query",
        "sessions/get",
        "runs/get",
        "runs/cancel",
        "runs/notifications",
    ] {
        routes = routes.route(&format!("/api/agent-sessions/v1/{path}"), post(dispatch));
    }
    routes
}

async fn dispatch(
    State(app): State<App>,
    uri: Uri,
    method: Method,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response> {
    if bytes.len() > LIMIT {
        return Err(Fault(
            StatusCode::PAYLOAD_TOO_LARGE,
            "budget_exceeded",
            "Request exceeds 1 MiB.",
        ));
    }
    if uri.query().is_some() || method == Method::HEAD {
        return Err(invalid());
    }
    let (kind, path) = if let Some(path) = uri.path().strip_prefix("/api/history/v1") {
        (HISTORY, path)
    } else {
        (
            SESSIONS,
            uri.path()
                .strip_prefix("/api/agent-sessions/v1")
                .ok_or_else(invalid)?,
        )
    };
    let op = path.trim_start_matches('/').replace('/', ".");
    let caller = Caller::authorize(&app, &headers, kind, &method, path, &op, &bytes).await?;
    let input: Value = if bytes.is_empty() && method == Method::GET {
        json!({})
    } else {
        serde_json::from_slice(&bytes).map_err(|_| invalid())?
    };
    if !input.is_object() {
        return Err(invalid());
    }
    if kind == HISTORY && op.starts_with("attachments.") {
        return attachments::dispatch(&app, &caller, &op, &input).await;
    }
    let value = match (kind, op.as_str()) {
        (HISTORY, _) => history::dispatch(&app, &caller, &op, &input).await?,
        (_, "profiles.list" | "launch.options" | "sessions.start") => {
            launch::dispatch(&app, &caller, &op, &input).await?
        }
        _ => sessions::dispatch(&app, &caller, &op, &input).await?,
    };
    let body = serde_json::to_vec(&value).map_err(|_| unavailable())?;
    if body.len() > LIMIT {
        return Err(budget());
    }
    caller.revalidate(&app).await?;
    if kind == HISTORY {
        history::current(&app, &caller, &op, &value).await?;
    }
    Ok(([(header::CONTENT_TYPE, "application/json")], body).into_response())
}
