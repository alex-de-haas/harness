//! One projection per active user grant. Subscribe before reading SQLite and
//! keep only the latest snapshot, even for a slow or suspended browser.
use super::*;
use auth::Actor;
use axum::{
    Extension,
    extract::State,
    response::sse::{Event, KeepAlive, Sse},
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, convert::Infallible, sync::Weak};
use tokio::sync::{broadcast, watch};

#[derive(Clone, Default)]
struct Projection {
    data: Arc<Value>,
    workflows_checked: bool,
}

type Feed = watch::Receiver<Projection>;

pub struct Hub {
    changes: broadcast::Sender<String>,
    feeds: Mutex<HashMap<String, Weak<Feed>>>,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            changes: broadcast::channel(256).0,
            feeds: Mutex::default(),
        }
    }
}

impl Hub {
    pub async fn connect(&self, file: &Path) -> std::result::Result<SqlitePool, sqlx::Error> {
        // Install connection-local triggers only after all referenced tables exist.
        let setup = database(file).await?;
        let options = setup.connect_options();
        setup.close().await;
        let changes = self.changes.clone();
        SqlitePoolOptions::new()
            .max_connections(6)
            .after_connect(|db, _| {
                Box::pin(async move {
                    sqlx::Executor::execute(db, include_str!("sidebar.sql")).await?;
                    Ok(())
                })
            })
            .after_release(move |db, _| {
                let changes = changes.clone();
                Box::pin(async move {
                    // SQLx returns the connection after commit/rollback. Publishing in
                    // an SQLite update or commit hook would race the committed read.
                    let owners = sqlx::query_scalar::<_, String>(
                        "DELETE FROM temp.sidebar_changes RETURNING owner",
                    )
                    .fetch_all(db)
                    .await?;
                    for owner in owners.into_iter().collect::<HashSet<_>>() {
                        let _ = changes.send(owner);
                    }
                    Ok(true)
                })
            })
            .connect_with((*options).clone())
            .await
    }

    async fn subscribe(&self, app: &App, actor: Actor) -> Arc<Feed> {
        let key = providers::fingerprint(&json!([actor.user, actor.token]));
        let mut feeds = self.feeds.lock().await;
        feeds.retain(|_, feed| feed.strong_count() > 0);
        if let Some(feed) = feeds.get(&key).and_then(Weak::upgrade) {
            return feed;
        }
        let (tx, rx) = watch::channel(Projection::default());
        let feed = Arc::new(rx);
        feeds.insert(key, Arc::downgrade(&feed));
        let changes = self.changes.subscribe();
        let app = app.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = tx.closed() => {},
                _ = project(&app, &actor, changes, &tx) => {},
            }
        });
        feed
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    progress: Option<Progress>,
    code_status: Option<CodeStatus>,
    merged: u32,
    open: u32,
    drafts: u32,
    closed: u32,
}

#[derive(Deserialize, Serialize)]
struct Progress {
    completed: u32,
    skipped: u32,
    total: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum CodeStatus {
    Changes,
    Branch,
    Failed,
    Draft,
    Closed,
    Unknown,
    Open,
    Ready,
    Merged,
}

type Summaries = HashMap<String, Option<Summary>>;

async fn receive(
    app: &App,
    actor: &Actor,
    ids: &[String],
    tx: &watch::Sender<Summaries>,
) -> Result<()> {
    let mut response = app.bridge.summaries(&actor.token, ids).await?;
    let mut line = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| bad())? {
        for byte in chunk {
            if byte == b'\n' {
                if let Some(data) = line.strip_prefix(b"data:") {
                    let patch = serde_json::from_slice::<Summaries>(data).map_err(|_| bad())?;
                    tx.send_modify(|current| current.extend(patch));
                }
                line.clear();
            } else if line.len() < 1024 * 1024 {
                line.push(byte);
            } else {
                return Err(bad());
            }
        }
    }
    Err(bad())
}

async fn follow(app: &App, actor: &Actor, ids: &[String], tx: watch::Sender<Summaries>) {
    if ids.is_empty() {
        return std::future::pending().await;
    }
    let mut retry = 2;
    loop {
        let result = receive(app, actor, ids, &tx).await;
        // Never preserve a merged badge across loss of source authority.
        if !tx.borrow().is_empty() {
            tx.send_replace(HashMap::new());
            retry = 2;
        }
        if matches!(result, Err(Problem(StatusCode::NOT_FOUND, _))) {
            // Older Core: no per-workspace fallback.
            retry = 60;
        }
        tokio::time::sleep(Duration::from_secs(retry)).await;
        retry = (retry * 2).min(60);
    }
}

fn scope(local: &Value) -> Vec<String> {
    let mut ids: Vec<_> = local["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            row["coreId"]
                .as_str()
                .filter(|id| pulls::is_key(id))
                .map(str::to_owned)
        })
        .collect();
    ids.sort_unstable();
    ids
}

fn publish(
    tx: &watch::Sender<Projection>,
    local: &Value,
    summaries: &Summaries,
    workflows_checked: bool,
) {
    let mut value = local.clone();
    if let Some(rows) = value["workspaces"].as_array_mut() {
        for row in rows {
            if let Some(id) = row["coreId"].as_str()
                && let Some(summary) = summaries.get(id)
            {
                row["summary"] = json!(summary);
            }
        }
    }
    tx.send_if_modified(|current| {
        if *current.data == value && current.workflows_checked == workflows_checked {
            return false;
        }
        current.data = Arc::new(value);
        current.workflows_checked = workflows_checked;
        true
    });
}

async fn project(
    app: &App,
    actor: &Actor,
    mut changes: broadcast::Receiver<String>,
    tx: &watch::Sender<Projection>,
) -> Result<()> {
    let mut local = api::sidebar_snapshot(&app.db, &actor.user).await?;
    let mut check = tokio::time::interval(Duration::from_secs(20));
    check.tick().await;
    loop {
        let ids = scope(&local);
        let (updates, mut summaries) = watch::channel(HashMap::new());
        let source = follow(app, actor, &ids, updates);
        // Core's summary stream carries progress and Git badges only. Keep the
        // workflow check independent so a slow Core never delays local events.
        let refresh = async |delay: bool| {
            if delay {
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
            areas::reconcile(app, actor).await
        };
        let mut checked = ids.is_empty();
        let workflows = refresh(false);
        tokio::pin!(source, workflows);
        publish(tx, &local, &summaries.borrow(), checked);
        loop {
            tokio::select! {
                _ = check.tick() => {
                    let (current, _) = auth::verify(app, &actor.token).await?;
                    if current.user != actor.user { return Err(auth::denied()); }
                    continue;
                }
                _ = &mut source => return Ok(()),
                result = &mut workflows, if !ids.is_empty() => {
                    workflows.set(refresh(true));
                    checked = true;
                    if matches!(result, Ok(true)) {
                        local = api::sidebar_snapshot(&app.db, &actor.user).await?;
                        if ids != scope(&local) { break; }
                    }
                }
                updated = summaries.changed() => {
                    if updated.is_err() { return Ok(()); }
                }
                changed = changes.recv() => {
                    match changed {
                        Ok(owner) if owner != actor.user => continue,
                        Err(broadcast::error::RecvError::Closed) => return Ok(()),
                        _ => {}
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    changes = changes.resubscribe();
                    local = api::sidebar_snapshot(&app.db, &actor.user).await?;
                    if ids != scope(&local) { break; }
                }
            }
            publish(tx, &local, &summaries.borrow_and_update(), checked);
        }
    }
}

pub async fn snapshot(State(app): State<App>, Extension(actor): Extension<Actor>) -> Reply {
    let feed = app.sidebar.subscribe(&app, actor).await;
    let mut rx = (*feed).clone();
    let unavailable = || Problem(StatusCode::SERVICE_UNAVAILABLE, "Меню временно недоступно");
    rx.wait_for(|view| !view.data.is_null())
        .await
        .map_err(|_| unavailable())?;
    // A fallback GET may be the only subscriber. Give both Core reads time
    // to finish before dropping the feed, even when badges arrive first.
    // The primary SSE path delivers local rows immediately, independently of Core.
    let _ = tokio::time::timeout(
        Duration::from_secs(2),
        rx.wait_for(|view| {
            view.workflows_checked
                && view.data["workspaces"].as_array().is_none_or(|rows| {
                    rows.iter()
                        .all(|row| row.get("coreId").is_none() || row.get("summary").is_some())
                })
        }),
    )
    .await;
    Ok(Json((*rx.borrow().data).clone()))
}

fn delta(previous: &Value, next: &Value) -> Value {
    let mut patch = json!({});
    for key in ["chats", "workspaces"] {
        let mut old: HashMap<_, _> = previous[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| (&row["id"], row))
            .collect();
        let mut updated = vec![];
        for row in next[key].as_array().into_iter().flatten() {
            if old.remove(&row["id"]) != Some(row) {
                updated.push(row);
            }
        }
        if !updated.is_empty() || !old.is_empty() {
            patch[key] = json!({"updated":updated,"removed":old.keys().collect::<Vec<_>>()});
        }
    }
    patch
}

pub async fn events(State(app): State<App>, Extension(actor): Extension<Actor>) -> Response {
    let feed = app.sidebar.subscribe(&app, actor).await;
    let mut rx = (*feed).clone();
    rx.mark_changed();
    let stream = futures_util::stream::unfold(
        (feed, rx, Arc::new(Value::Null), 0_u64),
        |(feed, mut rx, previous, revision)| async move {
            loop {
                rx.changed().await.ok()?;
                let next = rx.borrow_and_update().data.clone();
                if next.is_null() || next == previous {
                    continue;
                }
                let revision = revision + 1;
                let event = if previous.is_null() {
                    Event::default().event("snapshot").data(next.to_string())
                } else {
                    Event::default()
                        .event("patch")
                        .data(delta(&previous, &next).to_string())
                }
                .id(revision.to_string());
                return Some((Ok::<_, Infallible>(event), (feed, rx, next, revision)));
            }
        },
    );
    (
        [("x-accel-buffering", "no")],
        Sse::new(stream).keep_alive(KeepAlive::default()),
    )
        .into_response()
}
