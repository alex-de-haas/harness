use super::*;
use axum::http::HeaderMap;

// Assistant calls use a provider credential from Core. Never fall back to a
// browser cookie or put this short-lived capability into the worker's grants.
pub async fn verify(app: &App, headers: &HeaderMap) -> Result<Value> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(auth::unauthorized)?;
    let identity = app.core.verify_assistant(token, "default").await?;
    if identity["hostRole"] != "host.admin" {
        return Err(auth::denied());
    }
    Ok(identity)
}

pub async fn available_apps(app: &App) -> Result<Value> {
    Ok(app.core.app_directory().await?)
}
