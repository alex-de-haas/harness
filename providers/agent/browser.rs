//! Browser administration is authenticated by Core for this installation only.
//! A provider credential or an agent implementation ID is never an admin grant.
use super::{App, Json, Problem, Reply, Result, Router, StatusCode, Value, json};
use crate::APP_ID;
use axum::{
    extract::{FromRequestParts, Request, State},
    http::{HeaderMap, HeaderValue, header, request::Parts},
    middleware::Next,
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/", get(index))
        .route("/settings", get(index))
        .route("/settings/", get(index))
        .route(
            "/icon.svg",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon.svg")),
                )
            }),
        )
        .route(
            "/settings.css",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    super::CSS,
                )
            }),
        )
        .route(
            "/settings.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    super::JS,
                )
            }),
        )
        .route("/api/config", get(config))
        .route("/api/auth/exchange", post(exchange))
        .route("/api/auth/logout", post(logout))
}

async fn index() -> Html<&'static str> {
    Html(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/settings/index.html"
    )))
}

pub(super) async fn no_store(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
        "default-src 'self'; base-uri 'none'; object-src 'none'; script-src 'self'; style-src 'self'"));
    response
}

const SIGN_IN: Problem = Problem(
    StatusCode::UNAUTHORIZED,
    "login_required",
    "Войдите в приложение провайдера.",
);
const FORBIDDEN: Problem = Problem(
    StatusCode::FORBIDDEN,
    "admin_required",
    "Изменять подключения могут только администраторы.",
);
const INVALID_CONFIG: Problem = Problem(
    StatusCode::SERVICE_UNAVAILABLE,
    "auth_unavailable",
    "Проверьте настройки входа Core.",
);

fn public_origin() -> Result<String> {
    let value = std::env::var("HOSTY_CORE_PUBLIC_ORIGIN").map_err(|_| INVALID_CONFIG)?;
    let url = reqwest::Url::parse(&value).map_err(|_| INVALID_CONFIG)?;
    let origin = url.origin().ascii_serialization();
    if !matches!(url.scheme(), "http" | "https") || url.as_str() != format!("{origin}/") {
        return Err(INVALID_CONFIG);
    }
    Ok(origin)
}

async fn config(State(app): State<App>) -> Reply {
    if app.core.protocol().await?["version"] != 2 {
        return Err(INVALID_CONFIG);
    }
    Ok(Json(
        json!({"appId":APP_ID,"coreOrigin":public_origin()?,"protocol":2}),
    ))
}

fn check(headers: &HeaderMap) -> Result<()> {
    if headers.get(super::REQUEST_HEADER).is_some_and(|v| v == "1") {
        Ok(())
    } else {
        Err(FORBIDDEN)
    }
}

pub(super) fn token(headers: &HeaderMap) -> Result<&str> {
    if let Some(bearer) = headers.get(header::AUTHORIZATION) {
        return bearer
            .to_str()
            .ok()
            .and_then(|value| value.strip_prefix("Bearer "))
            .filter(|value| !value.is_empty())
            .ok_or(SIGN_IN);
    }
    headers
        .get(header::COOKIE)
        .and_then(|h| h.to_str().ok())
        .and_then(|v| {
            v.split(';')
                .find_map(|s| s.trim().strip_prefix(super::COOKIE))
        })
        .filter(|s| !s.is_empty())
        .ok_or(SIGN_IN)
}

async fn verify(app: &App, grant: &str) -> Result<()> {
    let identity = app
        .core
        .revalidate(grant)
        .await
        .map_err(|e| match e.status() {
            Some(401) => SIGN_IN,
            Some(403) => FORBIDDEN,
            _ => e.into(),
        })?;
    if identity["appId"] != APP_ID
        || identity["active"] != true
        || identity["userId"]
            .as_str()
            .is_none_or(|v| v.trim().is_empty())
    {
        return Err(SIGN_IN);
    }
    if identity["hostRole"] != "host.admin" {
        return Err(FORBIDDEN);
    }
    Ok(())
}

pub(super) struct Admin;

impl FromRequestParts<App> for Admin {
    type Rejection = Problem;
    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self> {
        check(&parts.headers)?;
        verify(app, token(&parts.headers)?).await?;
        Ok(Self)
    }
}

fn cookie(token: &str, seconds: u64) -> Result<HeaderValue> {
    if !token
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"-_.~+/=".contains(&c))
    {
        return Err(SIGN_IN);
    }
    let policy = if public_origin()?.starts_with("https://") {
        "SameSite=None; Secure"
    } else {
        "SameSite=Lax"
    };
    HeaderValue::from_str(&format!(
        "{}{token}; Path=/; HttpOnly; Max-Age={seconds}; {policy}",
        super::COOKIE
    ))
    .map_err(|_| SIGN_IN)
}

async fn exchange(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response> {
    check(&headers)?;
    let data = app
        .core
        .exchange(
            body["code"].as_str().ok_or(SIGN_IN)?,
            body["codeVerifier"].as_str().ok_or(SIGN_IN)?,
        )
        .await?;
    let grant = data["accessToken"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(SIGN_IN)?;
    let seconds = data["expiresInSeconds"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(SIGN_IN)?;
    verify(&app, grant).await?;
    let response = if body["embedded"] == true {
        json!({"accessToken": grant})
    } else {
        json!({"ok":true})
    };
    Ok((
        [(header::SET_COOKIE, cookie(grant, seconds)?)],
        Json(response),
    )
        .into_response())
}

async fn logout(headers: HeaderMap) -> Result<Response> {
    check(&headers)?;
    Ok((
        [(header::SET_COOKIE, cookie("", 0)?)],
        Json(json!({"ok":true})),
    )
        .into_response())
}
