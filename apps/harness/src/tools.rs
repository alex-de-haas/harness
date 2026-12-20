//! User-wide tool preferences. Core remains authoritative for grants and skill content.
use super::*;
use auth::Actor;
use axum::{
    Extension,
    extract::{Path as Param, State},
};
use reqwest::Method;
use std::collections::HashSet;

mod mcp;
pub(crate) mod platform;
#[cfg(test)]
mod tests;

pub use mcp::attach_mcp;
pub(crate) use mcp::{replay_allowed, workflow_policy, workflow_supported};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/mcp", get(mcp::catalog).put(mcp::save))
        .route("/api/mcp/access", post(mcp::request_access))
        .route("/api/mcp/access/{id}", get(mcp::access_status))
        .route("/api/skills", get(library))
        .route("/api/skills/sources", get(sources))
        .route("/api/skills/{action}", post(manage).delete(remove))
        .route("/api/skills/{id}/content", get(content))
}

fn digest(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub fn skill_ids(data: &Value) -> Result<Value> {
    let Some(value) = data.get("skillIds") else {
        return Ok(json!([]));
    };
    let ids = value
        .as_array()
        .filter(|v| v.len() <= 202)
        .ok_or_else(bad)?;
    let mut seen = HashSet::new();
    for item in ids {
        let id = item.as_str().filter(|&s| digest(s)).ok_or_else(bad)?;
        if !seen.insert(id) {
            return Err(bad());
        }
    }
    Ok(value.clone())
}

pub async fn profile_skills(app: &App, actor: &Actor, selection: &Value) -> Result<Value> {
    let Some(profile) = selection["profileId"].as_str() else {
        return Ok(json!([]));
    };
    let data: String = sqlx::query_scalar("SELECT data FROM profiles WHERE owner=? AND id=?")
        .bind(&actor.user)
        .bind(profile)
        .fetch_one(&app.db)
        .await?;
    skill_ids(&read_json(&data)?)
}

// A native session retains its configuration, even if the user later edits a profile.
pub fn same_skills(binding: &Value, ids: &Value) -> bool {
    binding
        .get("skillIds")
        .map_or_else(|| ids == &json!([]), |saved| saved == ids)
}

pub(crate) async fn installed_skills(app: &App) -> Result<Value> {
    app.bridge.service(Method::GET, "/skills", None).await
}

async fn library(State(app): State<App>) -> Reply {
    Ok(Json(installed_skills(&app).await?))
}

async fn sources(State(app): State<App>, Extension(actor): Extension<Actor>) -> Reply {
    let catalog = app
        .bridge
        .identity(&actor.token, Method::GET, "/api/source-connections", None)
        .await?;
    let connections: Vec<_> = catalog["connections"]
        .as_array()
        .ok_or_else(providers::unavailable)?
        .iter()
        .filter(|c| c["id"].is_string() && c["label"].is_string())
        .map(|c| json!({"id":c["id"],"label":c["label"],"provider":c["provider"]}))
        .collect();
    Ok(Json(json!({"connections":connections})))
}

async fn manage(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param(action): Param<String>,
    Json(data): Json<Value>,
) -> Reply {
    // Whitelist the four operations. In particular do not expose Core's internal export routes.
    match action.as_str() {
        "discover" | "install" if data.is_object() => {}
        "check-updates" | "update" if data.get("skillIds").is_some() => {
            skill_ids(&data)?;
        }
        _ => return Err(bad()),
    }
    Ok(Json(
        app.bridge
            .identity(
                &actor.token,
                Method::POST,
                &format!("/api/skills/{action}"),
                Some(&data),
            )
            .await?,
    ))
}

async fn remove(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param(id): Param<String>,
) -> Reply {
    if !digest(&id) {
        return Err(bad());
    }
    Ok(Json(
        app.bridge
            .identity(
                &actor.token,
                Method::DELETE,
                &format!("/api/skills/{id}"),
                None,
            )
            .await?,
    ))
}

async fn content(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param(id): Param<String>,
) -> Reply {
    if !digest(&id) {
        return Err(bad());
    }
    Ok(Json(
        app.bridge
            .identity(
                &actor.token,
                Method::GET,
                &format!("/api/skills/{id}/content?path=SKILL.md"),
                None,
            )
            .await?,
    ))
}
