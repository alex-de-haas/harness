use crate::{App, Problem, Result, accounts, native};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, OriginalUri, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqliteConnection};
use std::{collections::HashMap, path::PathBuf, time::Duration};
use tokio::sync::{Mutex, mpsc, oneshot};
use uuid::Uuid;
mod bridge;
mod controls;
mod delivery;
mod journal;
mod mcp;
mod sessions;
#[cfg(test)]
mod tests;
mod worker;
mod workflow;
mod worktree;

#[derive(Default)]
pub struct Runtime {
    commands: Mutex<HashMap<String, mpsc::Sender<controls::Input>>>,
    catalog: Mutex<HashMap<String, (std::time::Instant, Value)>>,
    changed: tokio::sync::Notify,
}
const INVALID: Problem = Problem(
    StatusCode::BAD_REQUEST,
    "invalid_request",
    "Проверьте параметры запроса.",
);
const DENIED: Problem = Problem(
    StatusCode::FORBIDDEN,
    "permission_denied",
    "Для этой операции нет разрешения.",
);
const MISSING: Problem = Problem(StatusCode::NOT_FOUND, "not_found", "Запись недоступна.");
const CONFLICT: Problem = Problem(
    StatusCode::CONFLICT,
    "revision_mismatch",
    "Состояние изменилось. Обновите данные.",
);
const UNSUPPORTED: Problem = Problem(
    StatusCode::UNPROCESSABLE_ENTITY,
    "unsupported",
    "Провайдер не поддерживает эту операцию.",
);
const CAPS: &[&str] = &[
    "session.resume",
    "subagents.native",
    "output.images",
    "mcp.core",
    "mcp.apps",
    "skills.catalog",
    "skills.exclusive-selection",
    "model.change-on-resume",
    "decisions.questions",
    "decisions.next-turn",
    "connections.usage",
    "workflow.consumer",
    "workflow.subagents",
    "workflow.profile-management",
];
fn id() -> String {
    Uuid::new_v4().to_string()
}
fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn string(v: &Value) -> Result<&str> {
    v.as_str().filter(|s| !s.trim().is_empty()).ok_or(INVALID)
}
fn uuid(s: &str) -> Result<&str> {
    Uuid::parse_str(s)
        .ok()
        .filter(|u| u.to_string() == s)
        .map(|_| s)
        .ok_or(INVALID)
}
fn now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}
fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub async fn init(app: &App) -> Result<()> {
    sqlx::raw_sql(include_str!("agent/schema.sql"))
        .execute(&app.db)
        .await?;
    journal::recover(app).await?;
    delivery::expire(app).await
}
pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/agent/v2/{*rest}", any(route))
        .layer(DefaultBodyLimit::max(1 << 20))
}
pub async fn cleanup(app: App) {
    let mut next_cleanup = std::time::Instant::now() + Duration::from_secs(3600);
    loop {
        tokio::time::sleep(Duration::from_secs(15)).await;
        if journal::reap(&app).await.is_err() {
            eprintln!("interrupted run check failed");
        }
        if std::time::Instant::now() >= next_cleanup {
            if delivery::expire(&app).await.is_err() {
                eprintln!("delivery cleanup failed");
            }
            next_cleanup = std::time::Instant::now() + Duration::from_secs(3600);
        }
    }
}

struct Auth {
    actor: Value,
    owner: String,
    hash: String,
}
impl Auth {
    fn provider(&self) -> &Value {
        &self.actor["provider"]
    }
    fn reference(&self, id: &str) -> Value {
        json!({"provider":self.provider(),"id":id})
    }
}
fn operation(method: &str, path: &[&str]) -> Result<&'static str> {
    Ok(match (method, path) {
        ("GET", ["capabilities"]) => "capabilities",
        ("GET", ["connections"]) => "connections.list",
        ("GET", ["connections", _, "models"]) => "connections.models",
        ("GET", ["connections", _, "usage"]) => "connections.usage",
        ("PUT", ["attachments", _, "chunks", _]) => "attachments.write",
        ("GET", ["sessions"]) => "sessions.list",
        ("GET", ["sessions", _]) => "sessions.read",
        ("PUT", ["sessions", _]) => "sessions.create",
        ("PUT", ["sessions", _, "runs", _]) => "runs.start",
        ("GET", ["runs", _]) => "runs.read",
        ("GET", ["runs", _, "closure"]) => "runs.closure",
        ("GET", ["runs", _, "events"]) => "runs.events",
        ("POST", ["runs", _, "responses"]) => "runs.respond",
        ("POST", ["runs", _, "controls"]) => "runs.control",
        ("GET", ["runs", _, "controls", _]) => "runs.controls.read",
        ("PUT", ["runs", _, "stop"]) => "runs.cancel",
        ("PUT", ["runs", _, "discard"]) => "runs.discard",
        ("GET", ["runs", _, "outputs", _]) => "runs.outputs.read",
        ("PUT", ["runs", _, "outputs", _, "ack"]) => "runs.outputs.ack",
        _ => return Err(MISSING),
    })
}
fn verify(app: &App, actor: Value, op: &str, p: &[&str], hash: String) -> Result<Auth> {
    let provider = &actor["provider"];
    if actor["operation"] != op
        || provider["appId"] != crate::APP_ID
        || provider["installationId"] != app.installation
        || provider["key"] != "default"
        || !provider["implementationId"].is_null()
        || (actor["cleanupOnly"] == true
            && !matches!(
                op,
                "runs.closure" | "runs.cancel" | "runs.discard" | "runs.controls.read"
            ))
        || (p[0] == "sessions"
            && p.len() >= 2
            && !actor["sessionId"].is_null()
            && actor["sessionId"] != p[1])
        || (p[0] == "runs" && actor["runId"] != p[1])
        || (op == "runs.start" && actor["runId"] != p[3])
    {
        return Err(DENIED);
    }
    let mut keys = vec![app.installation.as_str()];
    for k in ["userId", "principalId", "callerAppId", "callerInstallation"] {
        keys.push(string(&actor[k]).map_err(|_| DENIED)?);
    }
    let owner = digest(serde_json::to_vec(&keys)?);
    Ok(Auth { actor, hash, owner })
}
async fn route(
    State(app): State<App>,
    OriginalUri(uri): OriginalUri,
    method: Method,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response> {
    let path = uri
        .path_and_query()
        .ok_or(INVALID)?
        .as_str()
        .strip_prefix("/api/agent/v2")
        .ok_or(INVALID)?;
    let p: Vec<_> = uri
        .path()
        .strip_prefix("/api/agent/v2/")
        .ok_or(INVALID)?
        .split('/')
        .collect();
    let op = operation(method.as_str(), &p)?;
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .filter(|s| !s.is_empty())
        .ok_or(DENIED)?;
    let hash = digest(&bytes);
    let auth_body =
        json!({"token":token,"operation":op,"method":method.as_str(),"path":path,"bodyHash":hash});
    let actor = app.service("/agent/introspect", &auth_body).await?;
    let auth = verify(&app, actor, op, &p, hash)?;
    let input = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    let params: HashMap<String, String> = uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter_map(|s| s.split_once('='))
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    let data=match op{
        "capabilities"=>json!({"version":2,"eventVersions":["agent-event.1"],"capabilities":CAPS,"configuration":{"resumeCompatible":[]},"limits":{"maxCommandBytes":1048576,"maxSnapshotBytes":1048576,"maxEventBytes":2097152,"maxReplayBytes":67108864,"maxControls":256,"maxPageSize":100,"replayRetentionMs":86400000}}),
        "connections.list"=>page("connections",accounts::list(&app,"agent").await?.into_iter().map(|a|json!({"id":a.id,"revision":a.revision,"name":a.name,"ready":a.ready,"capabilities":CAPS})).collect(),&params)?,
        "connections.models"|"connections.usage"=>{
            let a=accounts::get(&app,"agent",p[1]).await?;
            let key=format!("{}:{}:{}",op,a.id,a.revision);
            let cached={
                let mut cache=app.active.catalog.lock().await;
                cache.retain(|_,(when,_)|when.elapsed()<Duration::from_secs(60));
                cache.get(&key).map(|(_,value)|value.clone())
            };
            if let Some(v)=cached {v} else {
                let config=native::Config{codex:app.codex.clone(),cwd:a.home.clone(),home:a.home,api_key:a.api_key};
                let v=if op=="connections.usage" {
                    native::usage(config).await
                }else{
                    let mut v=native::models(config).await?;
                    v["revision"]=a.revision.into();v["nextCursor"]=Value::Null;v
                };
                app.active.catalog.lock().await.insert(key,(std::time::Instant::now(),v.clone()));v
            }
        },
        "attachments.write"=>delivery::write(&app,&auth,uuid(p[1])?,p[3].parse().map_err(|_|INVALID)?,input).await?,
        "sessions.create"=>sessions::create(&app,&auth,uuid(p[1])?,input).await?,
        "sessions.read"=>sessions::read(&mut *app.db.acquire().await?,&auth,p[1]).await?,
        "sessions.list"=>sessions::list(&app,&auth,&params).await?,
        "runs.start"=>sessions::start(&app,&auth,uuid(p[1])?,uuid(p[3])?,input).await?,
        "runs.cancel"|"runs.respond"|"runs.control"=>controls::submit(&app,&auth,uuid(p[1])?,op,input).await?,
        "runs.controls.read"=>controls::read(&app,&auth,p[1],p[3]).await?,
        "runs.discard"=>delivery::discard(&app,&auth,p[1],input).await?,
        _=>{
            let snapshot=sessions::snapshot(&mut *app.db.acquire().await?,&auth,p[1]).await?;
            match op{
                "runs.events"=>return journal::stream(app,snapshot,params.get("after"),auth_body).await,
                "runs.outputs.read"|"runs.outputs.ack"=>return delivery::output(&app,&snapshot,p[3],input,op).await,
                "runs.closure"=>Value::Object(["ref","sessionId","generation","revision","state","phase","stopConfirmed","writerScopeClosed","pendingContinuations"].into_iter().filter_map(|key|snapshot.get(key).map(|v|(key.to_owned(),v.clone()))).collect()),
                _=>snapshot
            }
        }
    };
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(data),
    )
        .into_response())
}
fn page(name: &str, mut list: Vec<Value>, q: &HashMap<String, String>) -> Result<Value> {
    let limit = q
        .get("limit")
        .map_or(Ok(100), |s| s.parse::<usize>().map_err(|_| INVALID))?
        .clamp(1, 100);
    let key = |v: &Value| {
        if name == "sessions" {
            v["ref"]["id"].clone()
        } else {
            v["id"].clone()
        }
    };
    if let Some(cursor) = q.get("cursor") {
        let pos = list
            .iter()
            .position(|v| key(v) == cursor.as_str())
            .ok_or(INVALID)?;
        list.drain(..=pos);
    }
    let next = if list.len() > limit {
        key(&list[limit - 1])
    } else {
        Value::Null
    };
    list.truncate(limit);
    Ok(json!({(name):list,"nextCursor":next}))
}
