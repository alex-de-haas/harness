use super::*;
use axum::{
    extract::{Request, State},
    http::{HeaderMap, Method},
    middleware::Next,
};

pub fn unauthorized() -> Problem {
    Problem(StatusCode::UNAUTHORIZED, "Войдите в приложение")
}
pub fn denied() -> Problem {
    Problem(StatusCode::FORBIDDEN, "Нужны права администратора")
}
#[derive(Clone)]
pub struct Actor {
    pub user: String,
    pub token: String,
}
fn token(headers: &HeaderMap) -> Result<&str> {
    if let Some(h) = headers.get(header::AUTHORIZATION) {
        return h
            .to_str()
            .ok()
            .and_then(|v| v.strip_prefix("Bearer "))
            .filter(|v| !v.is_empty())
            .ok_or_else(unauthorized);
    }
    headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.split(';')
                .find_map(|c| c.trim().strip_prefix("harness_session="))
        })
        .filter(|s| !s.is_empty())
        .ok_or_else(unauthorized)
}
fn check(headers: &HeaderMap) -> Result<()> {
    if headers
        .get("x-harness-request")
        .and_then(|h| h.to_str().ok())
        != Some("1")
    {
        return Err(denied());
    }
    Ok(())
}
pub async fn verify(app: &App, token: &str) -> Result<(Actor, Value)> {
    let data = app.core.revalidate(token).await?;
    if data["active"] != true || data["appId"] != APP_ID {
        return Err(unauthorized());
    }
    if data["hostRole"] != "host.admin" {
        return Err(denied());
    }
    let user = data["userId"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(unauthorized)?;
    Ok((
        Actor {
            user: user.into(),
            token: token.into(),
        },
        data,
    ))
}
async fn remember(app: &App, actor: &Actor) {
    let mut tokens = app.credentials.lock().await;
    if tokens.get(&actor.user) != Some(&actor.token) {
        tokens.insert(actor.user.clone(), actor.token.clone());
        app.wake.notify_one();
    }
}
pub async fn protect(State(app): State<App>, mut req: Request, next: Next) -> Result<Response> {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        check(req.headers())?
    }
    let (actor, _) = match verify(&app, token(req.headers())?).await {
        Err(problem @ Problem(StatusCode::FORBIDDEN, _)) => {
            return Ok(([("x-harness-access", "revoked")], problem).into_response());
        }
        other => other?,
    };
    remember(&app, &actor).await;
    req.extensions_mut().insert(actor);
    Ok(next.run(req).await)
}
pub async fn config(State(app): State<App>) -> Reply {
    if app.core.protocol().await?["version"] != 2 {
        return Err(Problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "Несовместимая версия авторизации",
        ));
    }
    Ok(Json(
        json!({"appId":APP_ID,"coreOrigin":app.public,"protocol":2}),
    ))
}
pub async fn me(State(app): State<App>, headers: HeaderMap) -> Reply {
    let (actor, data) = verify(&app, token(&headers)?).await?;
    remember(&app, &actor).await;
    Ok(Json(data))
}
fn cookie(value: &str, age: u64, secure: bool) -> Result<HeaderValue> {
    if !value
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"-_.~+/=".contains(&c))
    {
        return Err(unauthorized());
    }
    let flags = if secure {
        "Secure; SameSite=None"
    } else {
        "SameSite=Lax"
    };
    HeaderValue::from_str(&format!(
        "harness_session={value}; Path=/; HttpOnly; Max-Age={age}; {flags}"
    ))
    .map_err(|_| unauthorized())
}
pub async fn exchange(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response> {
    check(&headers)?;
    let data = app
        .core
        .exchange(
            body["code"].as_str().ok_or_else(bad)?,
            body["codeVerifier"].as_str().ok_or_else(bad)?,
        )
        .await?;
    let key = data["accessToken"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(unauthorized)?;
    let (actor, _) = verify(&app, key).await?;
    let age = data["expiresInSeconds"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(unauthorized)?;
    let header = cookie(key, age, app.public.starts_with("https://"))?;
    remember(&app, &actor).await;
    Ok(([(header::SET_COOKIE, header)], Json(data)).into_response())
}
pub async fn logout(State(app): State<App>, headers: HeaderMap) -> Result<Response> {
    check(&headers)?;
    if let Ok(key) = token(&headers) {
        app.credentials.lock().await.retain(|_, v| v != key);
        app.feeds.logout(key);
    }
    Ok((
        [(
            header::SET_COOKIE,
            cookie("", 0, app.public.starts_with("https://"))?,
        )],
        Json(json!({"ok":true})),
    )
        .into_response())
}
