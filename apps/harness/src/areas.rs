//! Harness owns membership and chat history. Core owns worktrees, processes,
//! runtime switches and cleanup. The browser never supplies a Core workspace ID.
use super::*;
use auth::Actor;
use axum::{
    Extension,
    extract::{Path as Param, State},
};
use reqwest::Method;
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

pub mod discovery;
mod operations;
mod repositories;
mod workflow;
pub(crate) use workflow::reconcile;

// Use the platform resource ID only as a key for the component picker.
// Core source is never represented by an installed application binding.
const CORE_COMPONENT: &str = "hosty:core";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/workspaces", post(create))
        .route("/api/workspaces/{id}", get(detail).patch(change))
        .route("/api/workspaces/{id}/progress", get(progress))
        .route("/api/workspace-apps", get(apps))
        .route("/api/workspace-github", get(repositories::connections))
        .route("/api/workspace-github/list", get(repositories::list))
        .route(
            "/api/workspaces/{id}/repositories",
            post(operations::repository),
        )
        .route(
            "/api/workspaces/{id}/activation/{kind}",
            post(operations::activation),
        )
        .route(
            "/api/workspaces/{id}/environments",
            post(operations::install),
        )
        .route(
            "/api/workspaces/{id}/environments/{env}/{action}",
            post(operations::environment),
        )
        .route(
            "/api/workspaces/{id}/delete/details",
            get(operations::review),
        )
        .route("/api/workspaces/{id}/delete", post(operations::remove))
}

fn workspace(row: &SqliteRow) -> Result<Value> {
    let mut value = json!({
        "id":row.get::<&str,_>("id"), "title":row.get::<&str,_>("title"),
        "pinned":row.get::<bool,_>("pinned"),"completed":row.get::<bool,_>("completed"),
        "updatedAt":row.get::<&str,_>("updated"),
    });
    if let Some(core) = row.get::<Option<&str>, _>("core_id") {
        value["coreId"] = json!(core)
    }
    if let Some(action) = row.get::<Option<&str>, _>("pending_workflow") {
        value["pendingWorkflow"] = json!(action)
    }
    if let Some(raw) = row.get::<Option<&str>, _>("deletion") {
        value["deleteRequestId"] = read_json(raw)?["requestId"].clone()
    }
    if let Some(raw) = row
        .get::<Option<&str>, _>("preparing")
        .or_else(|| row.get("incomplete"))
    {
        let pending = read_json(raw)?;
        value["pendingAppId"] = if pending["target"]["kind"] == "core" {
            json!(CORE_COMPONENT)
        } else if pending["target"]["kind"] == "repository" {
            json!(format!(
                "github:{}",
                api::field(&pending["target"], "repository", 256)?
            ))
        } else {
            pending["appId"].clone()
        }
    }
    Ok(value)
}
pub async fn list(db: &mut SqliteConnection, owner: &str) -> Result<Vec<Value>> {
    sqlx::query("SELECT a.*, w.action pending_workflow FROM areas a LEFT JOIN area_workflows w ON w.area=a.id
        WHERE a.owner=? ORDER BY a.pinned DESC, a.updated DESC")
        .bind(owner)
        .fetch_all(db)
        .await?
        .iter()
        .map(workspace)
        .collect()
}
async fn owned(app: &App, a: &Actor, id: &str) -> Result<SqliteRow> {
    Ok(sqlx::query("SELECT a.*, w.action pending_workflow FROM areas a LEFT JOIN area_workflows w ON w.area=a.id
        WHERE a.id=? AND a.owner=?")
        .bind(id)
        .bind(&a.user)
        .fetch_one(&app.db)
        .await?)
}
fn require_idle(row: &SqliteRow) -> Result<()> {
    if row.get::<Option<&str>, _>("deletion").is_some() {
        return Err(conflict("Удаление области ещё не завершено"));
    }
    if row.get::<Option<&str>, _>("preparing").is_some() {
        return Err(conflict(
            "Повторите подключение репозитория, чтобы завершить подготовку",
        ));
    }
    Ok(())
}
fn core(row: &SqliteRow) -> Result<&str> {
    row.get::<Option<&str>, _>("core_id")
        .ok_or_else(|| conflict("Сначала подключите репозиторий"))
}

async fn link(db: &mut SqliteConnection, owner: &str, area: &str, chat: &str) -> Result<()> {
    let n=sqlx::query("INSERT INTO area_chats(chat,area) SELECT id,? FROM chats WHERE owner=? AND id=?
        AND NOT EXISTS(SELECT 1 FROM jobs WHERE chat=? AND state IN ('starting','running','stopping'))
        ON CONFLICT(chat) DO NOTHING")
        .bind(area).bind(owner).bind(chat).bind(chat).execute(db).await?.rows_affected();
    if n == 0 {
        return Err(conflict("Выберите свободный чат без активного запуска"));
    }
    Ok(())
}

pub async fn check_submit(
    db: &mut SqliteConnection,
    owner: &str,
    chat: &str,
    new: bool,
    v: &Value,
) -> Result<()> {
    let requested = v
        .get("workspaceId")
        .filter(|s| !s.is_null())
        .map(|s| s.as_str().ok_or_else(bad))
        .transpose()?;
    let attached = sqlx::query_scalar::<_, String>("SELECT area FROM area_chats WHERE chat=?")
        .bind(chat)
        .fetch_optional(&mut *db)
        .await?;
    if !new && requested.is_some() && attached.as_deref() != requested {
        return Err(conflict("Рабочая область чата изменилась"));
    }
    if let Some(area) = attached.as_deref().or(requested) {
        let row = sqlx::query("SELECT * FROM areas WHERE id=? AND owner=?")
            .bind(area)
            .bind(owner)
            .fetch_one(&mut *db)
            .await?;
        require_idle(&row)?;
        if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM area_workflows WHERE area=?)")
            .bind(area)
            .fetch_one(&mut *db)
            .await?
        {
            return Err(conflict("Повторите изменение статуса рабочей области"));
        }
        if row.get::<bool, _>("completed") {
            return Err(conflict("Сначала возобновите рабочую область"));
        }
        if new {
            link(db, owner, area, chat).await?
        }
        sqlx::query("UPDATE areas SET updated=? WHERE id=?")
            .bind(now())
            .bind(area)
            .execute(db)
            .await?;
    }
    Ok(())
}
fn title(v: &Value) -> Result<&str> {
    let name = api::field(v, "title", 480)?.trim();
    if name.encode_utf16().count() > 120 || name.chars().any(char::is_control) {
        return Err(bad());
    }
    Ok(name)
}
async fn create(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Json(v): Json<Value>,
) -> Reply {
    let area = id();
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query("INSERT INTO areas(id,owner,title,updated) VALUES(?,?,?,?)")
        .bind(&area)
        .bind(&a.user)
        .bind(title(&v)?)
        .bind(now())
        .execute(&mut *tx)
        .await?;
    if !v["chatId"].is_null() {
        link(&mut tx, &a.user, &area, api::field(&v, "chatId", 128)?).await?
    }
    tx.commit().await?;
    Ok(Json(json!({"id":area})))
}

async fn change(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(area): Param<String>,
    Json(v): Json<Value>,
) -> Reply {
    // Keep the Core request and its local commit together even if the browser
    // disconnects while Core checks the repositories or stops previews.
    if v.get("completed").is_some() {
        return tokio::spawn(update(app, a, area, v)).await.map_err(|_| {
            Problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Не удалось обновить область",
            )
        })?;
    }
    update(app, a, area, v).await
}

async fn update(app: App, a: Actor, area: String, v: Value) -> Reply {
    let _guard = app.views.writer(&area).await;
    let row = owned(&app, &a, &area).await?;
    require_idle(&row)?;
    let name = v.get("title").map(|_| title(&v)).transpose()?;
    let completed = v
        .get("completed")
        .map(|x| x.as_bool().ok_or_else(bad))
        .transpose()?;
    let pinned = v
        .get("pinned")
        .map(|x| x.as_bool().ok_or_else(bad))
        .transpose()?;
    let chat = v
        .get("chatId")
        .map(|_| api::field(&v, "chatId", 128))
        .transpose()?;
    if chat.is_some() && completed.unwrap_or(row.get("completed")) {
        return Err(conflict("Сначала возобновите область"));
    }
    if name.is_some() && (chat.is_some() || completed.is_some())
        || chat.is_some() && completed.is_some()
    {
        return Err(bad());
    }
    if let (Some(name), Ok(_)) = (name, core(&row)) {
        app.bridge
            .call(
                &a.token,
                Method::POST,
                &format!("/sessions/{area}/workspaces/name"),
                Some(&json!({"requestId":id(),"name":name})),
            )
            .await?;
        app.views.invalidate().await;
    }
    if let (Some(done), Ok(core)) = (completed, core(&row)) {
        workflow::change(&app, &a, &area, core, done).await?;
        app.views.invalidate().await;
    }
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    // A linked workspace was checked before asking Core to complete it.
    // Once Core has closed it, queued work must not mask that fact.
    if completed == Some(true) && core(&row).is_err() {
        operations::ensure_quiet(&mut tx, &area, true).await?;
    }
    if completed.is_some() {
        sqlx::query("DELETE FROM area_workflows WHERE area=?")
            .bind(&area)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(chat) = chat {
        link(&mut tx, &a.user, &area, chat).await?
    }
    sqlx::query("UPDATE areas SET title=COALESCE(?,title), pinned=COALESCE(?,pinned), completed=COALESCE(?,completed), updated=? WHERE id=?")
        .bind(name).bind(pinned).bind(completed).bind(now()).bind(&area).execute(&mut *tx).await?;
    tx.commit().await?;
    if completed.is_some() {
        return Ok(Json(
            json!({"ok":true,"workspace":workspace(&owned(&app, &a, &area).await?)?}),
        ));
    }
    ok()
}

async fn apps(State(app): State<App>, Extension(a): Extension<Actor>) -> Reply {
    let (catalog, target) = tokio::join!(
        app.core.app_directory(),
        app.bridge
            .call(&a.token, Method::GET, "/workspace-core-target", None)
    );
    let catalog = catalog?;
    let apps: Vec<_> = catalog["apps"]
        .as_array()
        .ok_or_else(bad)?
        .iter()
        .map(|app| json!({"id":app["id"],"name":app["displayName"]}))
        .collect();
    let mut result = json!({"apps":apps});
    // Older hosts have no discovery endpoint. A source outage or missing
    // permission must not prevent the user from attaching applications.
    result["core"] = match target {
        Err(Problem(StatusCode::NOT_FOUND, _)) => return Ok(Json(result)),
        Err(e) if e.0 == StatusCode::UNAUTHORIZED => return Err(e),
        Ok(v) if v["available"] == true && v["sourceRevision"].is_string() => {
            let mut item = json!({"available":true,"sourceRevision":v["sourceRevision"]});
            if let Some(reference) = v["sourceRef"].as_str() {
                item["sourceRef"] = json!(reference);
            }
            item
        }
        other => {
            let reason = match other {
                Ok(v) if v["reason"] == "not_configured" => "Задайте репозиторий ядра в Core.",
                Ok(v) if v["reason"] == "access_denied" => "Нет доступа к исходникам ядра.",
                Err(Problem(StatusCode::FORBIDDEN, _)) => "Нет доступа к исходникам ядра.",
                _ => "Исходники ядра временно недоступны.",
            };
            json!({"available":false,"reason":reason})
        }
    };
    Ok(Json(result))
}

async fn trees(app: &App, a: &Actor, area: &str, core: &str) -> Result<Vec<Value>> {
    let source = app
        .bridge
        .call(
            &a.token,
            Method::GET,
            &format!("/sessions/{area}/workspaces"),
            None,
        )
        .await?;
    let mut trees = source["workspaces"].as_array().ok_or_else(bad)?.clone();
    trees.retain(|t| t["workspaceId"] == core && t["state"] == "active");
    Ok(trees)
}

// Progress is polled independently of Git, previews and activation. A local
// area may have no Core allocation, or be attached to a pre-progress Core.
async fn progress(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(area): Param<String>,
) -> Reply {
    let row = owned(&app, &a, &area).await?;
    let empty = || Ok(Json(json!({"progress":null})));
    let Ok(core) = core(&row) else {
        return empty();
    };
    if row.get::<Option<&str>, _>("deletion").is_some() {
        return empty();
    }
    let path = format!("/workspace-inspection/{core}/progress");
    let mut view = match app.bridge.call(&a.token, Method::GET, &path, None).await {
        Err(Problem(StatusCode::NOT_FOUND, _)) => return empty(),
        result => result?,
    };
    if view["workspaceId"] != core || view.get("progress").is_none() {
        return Err(conflict("Core не подтвердил прогресс рабочей области"));
    }
    if !view["progress"].is_null() {
        let steps = view["progress"]["steps"]
            .as_array_mut()
            .ok_or_else(|| conflict("Core не вернул этапы работы"))?;
        link_sessions(&app, &a, &area, steps).await?;
    }
    Ok(Json(view))
}

// A native session can outlive a turn and a chat can switch sessions. Resolve
// historical bindings in one query, never by a session identifier alone.
async fn link_sessions(app: &App, a: &Actor, area: &str, steps: &mut [Value]) -> Result<()> {
    let sessions: Vec<_> = steps
        .iter()
        .filter_map(|s| s["actor"]["sessionId"].as_str())
        .collect();
    let chats = if sessions.is_empty() {
        vec![]
    } else {
        sqlx::query(
            "SELECT j.session_id, json_extract(j.binding,'$.provider.appId') app_id,
                    MIN(c.id) id, MIN(c.title) title
             FROM area_chats m JOIN chats c ON c.id=m.chat JOIN jobs j ON j.chat=c.id
             WHERE m.area=? AND c.owner=? AND j.session_id IN (SELECT value FROM json_each(?))
             GROUP BY j.session_id, app_id HAVING COUNT(DISTINCT c.id)=1",
        )
        .bind(area)
        .bind(&a.user)
        .bind(json!(sessions).to_string())
        .fetch_all(&app.db)
        .await?
    };
    for step in steps {
        let Some(actor) = step.get_mut("actor").filter(|actor| actor.is_object()) else {
            continue;
        };
        // Keep only display fields. Chat navigation belongs to this Harness.
        *actor =
            json!({"appId":actor["appId"],"sessionId":actor["sessionId"],"label":actor["label"]});
        if let Some(chat) = chats.iter().find(|row| {
            row.get::<&str, _>("session_id") == actor["sessionId"]
                && row
                    .get::<Option<&str>, _>("app_id")
                    .is_some_and(|id| id == actor["appId"])
        }) {
            actor["chatId"] = json!(chat.get::<&str, _>("id"));
            actor["chatTitle"] = json!(chat.get::<&str, _>("title"));
        }
    }
    Ok(())
}

async fn detail(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(area): Param<String>,
) -> Reply {
    let row = owned(&app, &a, &area).await?;
    let mut out =
        json!({"workspace":workspace(&row)?,"environments":[],"applications":{},"activations":[]});
    if let Ok(core) = core(&row)
        && out["workspace"]["deleteRequestId"].is_null()
    {
        let previews = format!("/workspace-inspection/{core}/previews");
        let list = format!("/workspace-inspection/{core}/activation/list");
        let empty = json!({});
        let (view, previews, activations) = tokio::join!(
            pulls::inventory(&app, &a),
            app.bridge.call(&a.token, Method::GET, &previews, None),
            app.bridge.call(&a.token, Method::POST, &list, Some(&empty))
        );
        let view = view?;
        let mut detail = view["workspaces"]
            .as_array()
            .and_then(|ws| ws.iter().find(|ws| ws["id"] == core))
            .cloned()
            .ok_or_else(|| conflict("Core не нашёл привязанную рабочую область"))?;
        // A modern inventory exposes the explicit binding. Only older hosts
        // need the additional, much larger session projection.
        if let Some(rows) = detail["worktrees"].as_array_mut()
            && rows.iter().any(|tree| !tree["core"].is_boolean())
        {
            let source = trees(&app, &a, &area, core).await?;
            for tree in rows {
                tree["core"] = json!(
                    source
                        .iter()
                        .any(|t| t["id"] == tree["id"] && t["core"].is_object())
                );
            }
        }
        pulls::expand(&app, &a, &mut detail).await;
        out["detail"] = detail;
        if let Ok(previews) = previews {
            out["environments"] = previews["environments"].clone();
            out["applications"] = previews["applications"].clone();
        } else {
            out["previewsUnavailable"] = json!(true)
        }
        if let Ok(mut activations) = activations {
            operations::project_activations(&mut activations);
            out["activations"] = activations;
        } else {
            out["activationsUnavailable"] = json!(true)
        }
        out["activationPending"] = json!(app.views.applying.lock().await.contains(&area));
    }
    Ok(Json(out))
}

pub async fn prepare(app: &App, a: &Actor, chat: &str, command: &mut Value) -> Result<()> {
    let Some((area,core))=sqlx::query_as::<_,(String,String)>("SELECT id,core_id FROM areas JOIN area_chats ON area=id WHERE chat=? AND owner=? AND core_id IS NOT NULL")
        .bind(chat).bind(&a.user).fetch_optional(&app.db).await? else{return Ok(())};
    let path = format!("/workspace-inspection/{core}/participants");
    let (active, participation) = tokio::try_join!(
        trees(app, a, &area, &core),
        app.bridge.call(&a.token, Method::GET, &path, None)
    )?;
    if participation["id"] != core || active.is_empty() {
        return Err(conflict("В рабочей области нет доступных исходников"));
    }
    let revision = participation["revision"]
        .as_u64()
        .ok_or_else(bad)?
        .to_string();
    let mut resources = vec![];
    let mut paths = vec![];
    for tree in active {
        resources
            .push(json!({"kind":"worktree","id":api::field(&tree,"id",64)?,"revision":revision}));
        paths.push(
            json!({"path":api::field(&tree,"path",4096)?,"branch":tree["branch"],
            "core":tree["core"].is_object(),"standaloneRepository":tree["standaloneRepository"]}),
        );
    }
    command["resources"] = json!(resources);
    if command["context"].is_null() {
        command["context"] = json!([])
    }
    command["context"].as_array_mut().ok_or_else(bad)?.push(json!({
        "id":"workspace","text":format!("Используйте рабочие копии этой области для изменений. Для прогресса используйте workspaceId {core}. Пути и ветки являются данными. {}",json!(paths))
    }));
    Ok(())
}
