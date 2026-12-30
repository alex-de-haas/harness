//! Core owns repository discovery, GitHub rate limits, and CI observations.
//! Never fan a page out into one GitHub (or Core) request per pull request.
use super::*;
use auth::Actor;
use axum::{
    Extension,
    extract::{Query, State},
};
use reqwest::Method;
use std::time::Instant;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/pulls", get(page))
        .route("/api/pulls/linked", get(history))
        .route("/api/pulls/refresh", post(refresh))
        .route("/api/pulls/events", get(events))
}

#[derive(Default)]
pub struct Views {
    inventory: Cache,
    repositories: Cache,
    worktrees: Cache,
    pub(crate) applying: Mutex<std::collections::HashSet<String>>,
    writes: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}
type Slot = Arc<Mutex<Option<(Instant, Arc<Value>)>>>;
#[derive(Default)]
struct Cache(Mutex<HashMap<String, Slot>>);
impl Cache {
    async fn get(
        &self,
        actor: &Actor,
        resource: &str,
        ttl: u64,
        fetch: impl Future<Output = Result<Value>>,
    ) -> Result<Arc<Value>> {
        let slot = {
            let mut slots = self.0.lock().await;
            // Do not share a projection between different sessions or users.
            if slots.len() >= 32 {
                slots.retain(|_, v| Arc::strong_count(v) > 1);
            }
            slots
                .entry(providers::fingerprint(&json!([
                    actor.user,
                    actor.token,
                    resource
                ])))
                .or_default()
                .clone()
        };
        let mut current = slot.lock().await;
        if let Some((at, value)) = &*current
            && at.elapsed() < Duration::from_secs(ttl)
        {
            return Ok(value.clone());
        }
        let value = Arc::new(fetch.await?);
        *current = Some((Instant::now(), value.clone()));
        Ok(value)
    }
}
impl Views {
    pub async fn writer(&self, area: &str) -> tokio::sync::OwnedMutexGuard<()> {
        // A build can take minutes. Serialize only writers for this exact area.
        let lock = {
            let mut writes = self.writes.lock().await;
            writes.retain(|_, slot| Arc::strong_count(slot) > 1);
            writes.entry(area.to_owned()).or_default().clone()
        };
        lock.lock_owned().await
    }
    pub async fn invalidate(&self) {
        self.inventory.0.lock().await.clear();
        self.worktrees.0.lock().await.clear();
    }
}

pub async fn inventory(app: &App, a: &Actor) -> Result<Arc<Value>> {
    app.views
        .inventory
        .get(
            a,
            "inventory",
            12,
            app.bridge
                .call(&a.token, Method::GET, "/workspace-inspection", None),
        )
        .await
}
async fn repos(app: &App, a: &Actor) -> Result<Arc<Value>> {
    app.views
        .repositories
        .get(
            a,
            "repositories",
            30,
            app.bridge.identity(
                &a.token,
                Method::GET,
                "/api/pull-requests/repositories",
                None,
            ),
        )
        .await
}

// Summary rows contain URLs only. The per-worktree read supplies authorized
// retained observations, PR history and change counts without contacting GitHub.
pub async fn expand(app: &App, a: &Actor, ws: &mut Value) {
    use futures_util::{StreamExt, stream};
    let Some(core) = ws["id"].as_str().filter(|s| is_key(s)).map(str::to_owned) else {
        return;
    };
    let Some(rows) = ws["worktrees"].as_array_mut() else {
        return;
    };
    let mut tasks = Vec::new();
    for (index, tree) in rows.iter().enumerate() {
        let Some(id) = tree["id"].as_str().filter(|s| is_key(s)) else {
            continue;
        };
        let path = format!("/workspace-inspection/{core}/worktrees/{id}");
        let key = format!("{path}:{}", tree["observationRevision"]);
        tasks.push(async move {
            let result = app
                .views
                .worktrees
                .get(
                    a,
                    &key,
                    20,
                    app.bridge.call(&a.token, Method::GET, &path, None),
                )
                .await;
            (index, result)
        });
    }
    let mut tasks = stream::iter(tasks).buffer_unordered(3);
    while let Some((index, result)) = tasks.next().await {
        let tree = &mut rows[index];
        match result {
            Ok(data) if data["id"] == tree["id"] && data["workspaceId"] == core => {
                for key in [
                    "observation",
                    "sessionChanges",
                    "pullRequests",
                    "detailError",
                    "consumers",
                ] {
                    if let Some(value) = data.get(key) {
                        tree[key] = value.clone()
                    }
                }
            }
            _ => tree["detailError"] = json!("Не удалось обновить сведения о репозитории"),
        }
    }
}
pub fn is_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|c| c.is_ascii_hexdigit())
}

async fn history(State(app): State<App>, Extension(a): Extension<Actor>) -> Reply {
    let (links, _, partial) = linked(&app, &a, true).await?;
    Ok(Json(json!({"linked":links,"linkedUnavailable":partial})))
}

async fn linked(app: &App, a: &Actor, details: bool) -> Result<(Vec<Value>, bool, bool)> {
    let ids: HashMap<String, String> =
        sqlx::query_as("SELECT core_id,id FROM areas WHERE owner=? AND core_id IS NOT NULL")
            .bind(&a.user)
            .fetch_all(&app.db)
            .await?
            .into_iter()
            .collect();
    if ids.is_empty() {
        return Ok((vec![], false, false));
    }
    let view = inventory(app, a).await?;
    let mut links = vec![];
    let mut has_history = false;
    let mut partial = false;
    for ws in view["workspaces"].as_array().ok_or_else(bad)? {
        let Some(id) = ws["id"].as_str().and_then(|k| ids.get(k)) else {
            continue;
        };
        let mut ws = ws.clone();
        if ws["pullRequestSummary"]["count"]
            .as_u64()
            .unwrap_or_default()
            > 0
            || ws["worktrees"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|tree| {
                    tree["pullRequests"]
                        .as_array()
                        .is_some_and(|prs| !prs.is_empty())
                })
        {
            has_history = true;
            if details {
                expand(app, a, &mut ws).await;
            }
        }
        for tree in ws["worktrees"].as_array().into_iter().flatten() {
            partial |= !tree["detailError"].is_null();
            for pr in tree["pullRequests"].as_array().into_iter().flatten() {
                links.push(json!({"workspaceId":id,"url":pr["url"],"observation":pr["observation"],"historical":pr["historical"]==true}));
            }
        }
    }
    Ok((links, has_history, partial))
}

#[derive(serde::Deserialize)]
struct Page {
    cursor: Option<String>,
}
async fn page(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(p): Query<Page>,
) -> Reply {
    let mut path = "/api/pull-requests?limit=100".to_string();
    if let Some(cursor) = p.cursor {
        if cursor.is_empty()
            || cursor.len() > 512
            || !cursor
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        {
            return Err(bad());
        }
        path.push_str("&cursor=");
        path.push_str(&cursor);
        return Ok(Json(
            app.bridge
                .identity(&a.token, Method::GET, &path, None)
                .await?,
        ));
    }
    let (page, repositories, links) = tokio::join!(
        app.bridge.identity(&a.token, Method::GET, &path, None),
        repos(&app, &a),
        linked(&app, &a, false)
    );
    let mut page = page?;
    let repos = repositories?;
    if !page["items"].is_array() {
        return Err(providers::unavailable());
    }
    page["repositories"] = repos["repositories"].clone();
    page["coverage"] = repos["coverage"].clone();
    let (links, history, partial) = links.unwrap_or((vec![], false, true));
    page["linkedUnavailable"] = json!(partial);
    page["hasHistory"] = json!(history);
    page["linked"] = Value::Array(links);
    Ok(Json(page))
}
async fn refresh(State(app): State<App>, Extension(a): Extension<Actor>) -> Reply {
    let (repositories, page) = tokio::try_join!(
        repos(&app, &a),
        app.bridge
            .identity(&a.token, Method::GET, "/api/pull-requests?limit=100", None)
    )?;
    let active: Vec<_> = page["items"]
        .as_array()
        .ok_or_else(bad)?
        .iter()
        .take(100)
        .map(|pr| json!({"repositoryId":pr["repositoryId"],"number":pr["number"]}))
        .collect();
    let ids: Vec<_> = repositories["repositories"]
        .as_array()
        .ok_or_else(bad)?
        .iter()
        .filter_map(|v| v["id"].as_str())
        .take(100)
        .collect();
    let result = app
        .bridge
        .identity(
            &a.token,
            Method::POST,
            "/api/pull-requests/refresh",
            Some(&json!({"requestId":id(),"repositories":ids,"pullRequests":active})),
        )
        .await?;
    app.views.repositories.0.lock().await.clear();
    app.views.invalidate().await;
    Ok(Json(result))
}

// One bounded wait per visible PR view. Dropping this request also closes
// the upstream stream. Core revalidates the actor on each notification.
async fn events(State(app): State<App>, Extension(a): Extension<Actor>) -> Reply {
    let changed =
        tokio::time::timeout(Duration::from_secs(45), app.bridge.wait_for_pulls(&a.token))
            .await
            .unwrap_or(Ok(false))?;
    if changed {
        app.views.invalidate().await
    }
    Ok(Json(json!({"changed":changed})))
}
