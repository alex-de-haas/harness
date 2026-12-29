use super::*;
use auth::Actor;
use axum::{
    Extension,
    extract::{Path as Param, Query, State},
    middleware,
    routing::{delete, put},
};
use sqlx::{Row, sqlite::SqliteRow};

mod connection_access;
mod navigation;
mod queue;
pub(crate) mod retry;

pub fn routes(app: App) -> Router<App> {
    Router::new()
        .merge(navigation::routes())
        .merge(areas::routes())
        .merge(pulls::routes())
        .merge(inputs::routes())
        .merge(tools::routes())
        .merge(links::routes())
        .merge(diagnostics::routes())
        .merge(recovery::routes())
        .route("/api/ui/bootstrap", get(bootstrap))
        .route("/api/connections", get(connections))
        .route("/api/profiles", get(profiles).post(create_profile))
        .route(
            "/api/profiles/{id}",
            put(update_profile).delete(remove_profile),
        )
        .route("/api/settings", get(settings).put(update_settings))
        .route(
            "/api/settings/mcp-connections",
            get(connection_access::list).put(connection_access::update),
        )
        .route("/api/chats", get(chats).post(create))
        .route("/api/sidebar", get(sidebar::snapshot))
        .route("/api/sidebar/events", get(sidebar::events))
        .route("/api/chats/{id}", get(history).patch(rename).delete(remove))
        .route("/api/chats/{id}/messages", post(send))
        .route("/api/chats/{id}/messages/{job}/retry", post(retry::send))
        .route(
            "/api/chats/{id}/outputs/{job}/{output}",
            get(outputs::download),
        )
        .route("/api/chats/{id}/queue/{job}", delete(dequeue))
        .route("/api/chats/{id}/queue/{job}/edit", post(queue::edit))
        .route("/api/chats/{id}/stop", post(stop))
        .route("/api/chats/{id}/resume", post(resume))
        .route("/api/chats/{id}/respond", post(respond))
        .route("/api/chats/{id}/dismiss", post(dismiss))
        .route_layer(middleware::from_fn_with_state(app, auth::protect))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Parent {
    parent_origin: String,
}

async fn bootstrap(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Query(parent): Query<Parent>,
) -> Reply {
    let data = app
        .core
        .ui_bootstrap(&actor.token, &parent.parent_origin)
        .await?;
    if data["userId"] != actor.user {
        return Err(auth::denied());
    }
    Ok(Json(data))
}

pub(super) fn field<'a>(data: &'a Value, name: &str, limit: usize) -> Result<&'a str> {
    data[name]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= limit)
        .ok_or_else(bad)
}
pub(super) fn request_id(data: &Value) -> Result<String> {
    Uuid::parse_str(field(data, "requestId", 36)?)
        .map(|id| id.to_string())
        .map_err(|_| bad())
}
fn selection(data: &Value) -> Result<Value> {
    let effort = if data["effort"].is_null() || data["effort"] == "" {
        None
    } else {
        Some(field(data, "effort", 128)?)
    };
    let profile = if data["profileId"].is_null() {
        None
    } else {
        Some(field(data, "profileId", 64)?)
    };
    Ok(
        json!({"connectionId":field(data,"connectionId",128)?,"model":field(data,"model",512)?,
        "effort":effort,"profileId":profile}),
    )
}
async fn connections(State(app): State<App>, Extension(a): Extension<Actor>) -> Reply {
    providers::catalog(&app, a).await
}

// Exact historical text used to recognize implicit defaults in old MCP turns.
// Never send this in place of the user's current instructions.
pub(crate) const DEFAULT_INSTRUCTIONS_PRE_017: &str = "Перед изменением кода создай через Core собственную рабочую область для этой задачи (prepare_workspace). \
    Если к чату уже привязана рабочая область этой задачи, используй её. \
    Меняй файлы только в рабочих копиях этой области с действующей арендой. \
    Если получить рабочую копию или аренду не удалось, остановись и сообщи об этом пользователю.";

pub(crate) const DEFAULT_INSTRUCTIONS: &str = "Перед изменением кода создай через Core собственную рабочую область для этой задачи (prepare_workspace). \
    Если к чату уже привязана рабочая область этой задачи, используй её. \
    Для исходников Hosty Core укажи в prepare_workspace поле target со значением {\"kind\":\"core\"}. \
    Если выбор ядра недоступен, сообщи об этом вместо подключения постороннего приложения. \
    Подключение исходников не даёт разрешения переключать или перезапускать ядро. \
    Меняй файлы только в рабочих копиях этой области с действующей арендой. \
    Если получить рабочую копию или аренду не удалось, остановись и сообщи об этом пользователю.";

pub(crate) async fn user_settings(app: &App, owner: &str) -> Result<(i64, String)> {
    let saved = sqlx::query_as::<_, (i64, String)>(
        "SELECT max_runs,instructions FROM settings WHERE owner=?",
    )
    .bind(owner)
    .fetch_optional(&app.db)
    .await?;
    Ok(saved.unwrap_or_else(|| (4, DEFAULT_INSTRUCTIONS.to_owned())))
}

async fn settings(State(app): State<App>, Extension(a): Extension<Actor>) -> Reply {
    let (max_runs, instructions) = user_settings(&app, &a.user).await?;
    Ok(Json(
        json!({"instructions":instructions,"maxRuns":max_runs}),
    ))
}
async fn update_settings(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Json(v): Json<Value>,
) -> Reply {
    let max = v["maxRuns"]
        .as_i64()
        .filter(|n| (1..=64).contains(n))
        .ok_or_else(bad)?;
    let instructions = v["instructions"]
        .as_str()
        .filter(|v| v.len() <= 65536)
        .ok_or_else(bad)?;
    sqlx::query("INSERT INTO settings(owner,max_runs,instructions) VALUES(?,?,?) ON CONFLICT(owner) DO UPDATE SET max_runs=excluded.max_runs,instructions=excluded.instructions")
        .bind(a.user).bind(max).bind(instructions).execute(&app.db).await?;
    app.wake.notify_one();
    ok()
}
pub(super) fn profile(data: Value, id: &str) -> Result<Value> {
    let mut p = selection(&data)?;
    p.as_object_mut().ok_or_else(bad)?.remove("profileId");
    p["id"] = json!(id);
    p["name"] = json!(field(&data, "name", 256)?.trim());
    if let Some(value) = data.get("description") {
        let text = value
            .as_str()
            .filter(|s| s.encode_utf16().count() <= 2000)
            .ok_or_else(bad)?;
        if !text.is_empty() {
            p["description"] = json!(text);
        }
    }
    p["instructions"] = json!(
        data["instructions"]
            .as_str()
            .filter(|v| v.len() <= 65536)
            .ok_or_else(bad)?
    );
    p["mcpLaunch"] = json!(data["mcpLaunch"] == true);
    if data["mcpEdit"] == true {
        p["mcpEdit"] = json!(true);
    }
    p["skillIds"] = tools::skill_ids(&data)?;
    Ok(p)
}
async fn profiles(State(app): State<App>, Extension(a): Extension<Actor>) -> Reply {
    let profiles =
        sqlx::query_scalar::<_, String>("SELECT data FROM profiles WHERE owner=? ORDER BY rowid")
            .bind(a.user)
            .fetch_all(&app.db)
            .await?
            .into_iter()
            .map(|raw| {
                let mut profile = read_json(&raw)?;
                profile["revision"] = json!(delegation::revision(&raw));
                Ok(profile)
            })
            .collect::<Result<Vec<_>>>()?;
    Ok(Json(json!({"profiles":profiles})))
}
async fn create_profile(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Json(v): Json<Value>,
) -> Reply {
    let id = id();
    sqlx::query("INSERT INTO profiles(id,owner,data) VALUES(?,?,?)")
        .bind(&id)
        .bind(&a.user)
        .bind(profile(v, &id)?.to_string())
        .execute(&app.db)
        .await?;
    Ok(Json(json!({"id":id})))
}
async fn update_profile(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(id): Param<String>,
    Json(v): Json<Value>,
) -> Reply {
    let expected = v
        .get("expectedRevision")
        .map(|value| value.as_i64().ok_or_else(bad))
        .transpose()?;
    let data = profile(v, &id)?.to_string();
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    if let Some(expected) = expected {
        let current: String =
            sqlx::query_scalar("SELECT data FROM profiles WHERE owner=? AND id=?")
                .bind(&a.user)
                .bind(&id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(missing)?;
        if delegation::revision(&current) != expected {
            return Err(conflict(
                "Профиль изменился. Загрузите новую версию перед сохранением.",
            ));
        }
    }
    if sqlx::query("UPDATE profiles SET data=? WHERE owner=? AND id=?")
        .bind(data)
        .bind(a.user)
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        == 0
    {
        return Err(missing());
    }
    tx.commit().await?;
    ok()
}
async fn remove_profile(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(id): Param<String>,
) -> Reply {
    if sqlx::query("DELETE FROM profiles WHERE owner=? AND id=?")
        .bind(a.user)
        .bind(id)
        .execute(&app.db)
        .await?
        .rows_affected()
        == 0
    {
        return Err(missing());
    }
    ok()
}

const SUMMARY:&str="SELECT c.*,
    (SELECT parent FROM chat_links WHERE child=c.id) AS parent_chat,
    (SELECT kind FROM chat_links WHERE child=c.id) AS link_kind,
    (SELECT area FROM area_chats WHERE chat=c.id) AS area_id,
    (SELECT j.selection FROM jobs j WHERE j.chat=c.id AND j.state IN ('starting','running','stopping')) AS active_selection,
    (SELECT COUNT(*) FROM jobs j WHERE j.chat=c.id AND j.state IN ('starting','running','stopping')) AS active,
    (SELECT COUNT(*) FROM jobs j WHERE j.chat=c.id AND j.state='queued') AS queued,
    (SELECT COUNT(*) FROM open_decisions d WHERE d.chat=c.id) AS attention
    FROM chats c WHERE owner=?";
fn summary(row: &SqliteRow) -> Result<Value> {
    let mut chat = read_json(
        row.get::<Option<&str>, _>("active_selection")
            .unwrap_or_else(|| row.get("selection")),
    )?;
    let problem = row.get::<Option<&str>, _>("problem");
    let paused = row.get::<bool, _>("paused");
    let status = if row.get::<i64, _>("active") > 0 {
        "running"
    } else if problem.is_some() {
        "error"
    } else if paused {
        "interrupted"
    } else if row.get::<i64, _>("queued") > 0 {
        "queued"
    } else {
        "idle"
    };
    chat["id"] = json!(row.get::<&str, _>("id"));
    chat["parentId"] = json!(row.get::<Option<&str>, _>("parent_chat"));
    chat["linkKind"] = json!(row.get::<Option<&str>, _>("link_kind"));
    if let Some(area) = row.get::<Option<&str>, _>("area_id") {
        chat["workspaceId"] = json!(area);
    }
    chat["title"] = json!(row.get::<&str, _>("title"));
    chat["updatedAt"] = json!(row.get::<&str, _>("updated"));
    chat["status"] = json!(status);
    chat["error"] = json!(problem);
    chat["pendingCount"] = json!(row.get::<i64, _>("attention"));
    chat["paused"] = json!(paused);
    Ok(chat)
}
async fn chats(State(app): State<App>, Extension(a): Extension<Actor>) -> Reply {
    Ok(Json(sidebar_snapshot(&app.db, &a.user).await?))
}
pub(crate) async fn sidebar_snapshot(db: &SqlitePool, user: &str) -> Result<Value> {
    let mut tx = db.begin().await?;
    let rows = sqlx::query(&format!("{SUMMARY} ORDER BY updated DESC"))
        .bind(user)
        .fetch_all(&mut *tx)
        .await?;
    let areas = areas::list(&mut tx, user).await?;
    tx.commit().await?;
    Ok(json!({"chats":rows.iter().map(summary).collect::<Result<Vec<_>>>()?, "workspaces":areas}))
}
fn entries<'a>(s: &'a Value, k: &str) -> impl Iterator<Item = &'a Value> {
    s[k].as_array().into_iter().flatten()
}
pub fn answer(s: &Value) -> String {
    answer::last(s).unwrap_or_default().into()
}
pub(crate) fn tool(job: &str, t: &Value) -> Value {
    let mut row = json!({"id":format!("{job}:tool:{}",t["id"]),"role":"tool","text":t["name"],
        "state":t["state"],"durationMs":t["durationMs"],"failed":matches!(t["state"].as_str(),Some("failed"|"cancelled"))});
    tool_history::describe(t, &mut row);
    row
}
pub(crate) fn message(job: &str, s: &Value, m: &Value) -> Option<Value> {
    let text = answer::message_text(s, m)?;
    Some(
        json!({"id":format!("{job}:message:{}",m["id"]),"role":m["role"],"text":text,
        "createdAt":m["createdAt"],"streaming":m["state"]=="streaming" && s["stopConfirmed"]!=true,"failed":m["state"]=="interrupted"}),
    )
}
pub(super) fn transcript(messages: &mut Vec<Value>, job: &str, s: &Value) {
    // Text-only consumers still need the same anchors for live user input.
    let anchors = outputs::entries(s)
        .map(|(id, _)| json!({"id":format!("{job}:output:{id}"),"role":"output"}));
    transcript_with_outputs(messages, job, s, anchors);
}
pub(super) fn transcript_with_outputs(
    messages: &mut Vec<Value>,
    job: &str,
    s: &Value,
    outputs: impl IntoIterator<Item = Value>,
) {
    let start = messages.len();
    messages.extend(outputs);
    messages.extend(
        entries(s, "tools")
            .filter(|t| recovery::root(t))
            .map(|t| tool(job, t)),
    );
    messages.extend(
        entries(s, "messages")
            .filter(|m| recovery::root(m) && (m["role"] == "assistant" || m["role"] == "system"))
            .filter_map(|m| message(job, s, m)),
    );
    if let Some(order) = s["timeline"].as_object() {
        messages[start..].sort_by_cached_key(|m| {
            m["id"]
                .as_str()
                .and_then(|id| id.split_once(':'))
                .and_then(|(_, key)| order.get(key))
                .and_then(Value::as_u64)
                .unwrap_or(u64::MAX)
        });
    }
    if let Some(text) = answer::extra(s) {
        messages.push(json!({"id":format!("{job}:result"),"role":"assistant","text":text}));
    }
    recovery::add_agents(messages, start, job, s);
}
async fn history(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(id): Param<String>,
) -> Reply {
    let mut tx = app.db.begin().await?;
    let mut chat = summary(
        &sqlx::query(&format!("{SUMMARY} AND id=?"))
            .bind(&a.user)
            .bind(&id)
            .fetch_one(&mut *tx)
            .await?,
    )?;
    let retryable = if chat["paused"] == true {
        retry::candidate(&mut tx, &a.user, &id)
            .await?
            .map(|r| r.get::<String, _>("id"))
    } else {
        None
    };
    let mut messages = vec![];
    let mut queue = vec![];
    let mut pending = vec![];
    let mut metrics = Value::Null;
    let mut recovery_info = Value::Null;
    let mut live = Value::Null;
    let mut live_input = false;
    let mut delivering = None;
    let mut applied = Vec::new();
    let mut backfill = None;
    let mut authors = serde_json::Map::new();
    let mut files = outputs::history(&mut tx, &id).await?;
    let rows = sqlx::query(&format!(
        "SELECT id,selection,text,state,reason,context,snapshot,binding IS NOT NULL AS bound,
        CASE WHEN j.state='queued' THEN {} END AS editable,
        CASE WHEN j.state='queued' THEN EXISTS(SELECT 1 FROM pending_live_inputs WHERE job=j.id) END AS awaiting_live,
        json_extract(binding,'$.provider.appId') AS provider,l.source,l.anchor,a.apps
        FROM jobs j LEFT JOIN live_inputs l ON l.job=j.id
        LEFT JOIN input_apps a ON a.job=j.id WHERE chat=? ORDER BY seq",
        queue::EDITABLE
    ))
    .bind(&id)
    .fetch_all(&mut *tx)
    .await?;
    for j in rows {
        let job = j.get::<&str, _>("id");
        let text = j.get::<&str, _>("text");
        let state = j.get::<&str, _>("state");
        if let Some(source) = j.get::<Option<String>, _>("source") {
            if state == "queued" {
                delivering = Some(text.to_owned());
            } else {
                applied.push((
                    source,
                    j.get::<String, _>("anchor"),
                    json!({"id":job,"role":"user","text":text,
                    "deliveryUnknown":state=="failed"}),
                ));
            }
            continue;
        }
        if state == "queued" {
            let mut item = read_json(j.get("selection"))?;
            item["id"] = json!(job);
            item["text"] = json!(text);
            item["reason"] = json!(j.get::<&str, _>("reason"));
            item["editable"] = json!(j.get::<bool, _>("editable"));
            item["awaitingLiveInput"] = json!(j.get::<bool, _>("awaiting_live"));
            let context = j.get::<&str, _>("context");
            item["context"] = json!(context.strip_prefix("fresh:").unwrap_or(context));
            item["freshSession"] = json!(context.starts_with("fresh:"));
            if let Some(apps) = j.get::<Option<&str>, _>("apps") {
                item["appIds"] = read_json(apps)?;
            }
            queue.push(item);
            continue;
        }
        let active = matches!(state, "starting" | "running" | "stopping");
        if active && (!chat["error"].is_null() || state == "stopping") {
            recovery_info = json!({"job":job,"interrupted":false,"stopping":state=="stopping"});
        }
        let selected = read_json(j.get("selection"))?;
        authors.insert(
            job.into(),
            json!({
                "connectionId": selected["connectionId"], "profileId":selected["profileId"],
                "appId":j.get::<Option<&str>,_>("provider")
            }),
        );
        let mut prompt = json!({"id":job,"role":"user","text":text,"failed":state=="failed"});
        if let Some(apps) = j.get::<Option<&str>, _>("apps") {
            prompt["appIds"] = read_json(apps)?;
        }
        let snapshot = j
            .get::<Option<&str>, _>("snapshot")
            .map(read_json)
            .transpose()?;
        if state == "failed"
            && let Some(reason) = snapshot.as_ref().and_then(retry::reason)
        {
            prompt["failureReason"] = json!(reason);
            prompt["retryable"] = json!(retryable.as_deref() == Some(job));
            if chat["error"] == retry::UNSENT {
                chat["error"] = Value::Null;
            }
        }
        messages.push(prompt);
        let items = files.remove(job).unwrap_or_default();
        if let Some(mut snapshot) = snapshot {
            if state == "running" && steering::supported(&mut tx, job, &snapshot).await? {
                live_input = true;
            }
            if let Some(observed) = snapshot["firstObservedAt"].as_str() {
                authors.get_mut(job).unwrap()["firstObservedAt"] = json!(observed);
            }
            if state == "running"
                && !recovery::uncertain(&snapshot)
                && snapshot["lastSequence"].is_string()
            {
                live = json!({"job":job,"sequence":snapshot["lastSequence"]});
            } else if !active && j.get::<bool, _>("bound") {
                // Older snapshots stored output IDs only in the transfer table.
                if snapshot["outputs"].is_null() && !items.is_empty() {
                    snapshot["outputs"] = items
                        .iter()
                        .map(|m| json!({"id":m["output"]["id"]}))
                        .collect();
                }
                if recovery::timeline::needs_backfill(&snapshot) {
                    backfill = Some((job.to_owned(), snapshot["outputs"].take()));
                }
            }
            metrics = diagnostics::metrics(&snapshot);
            transcript_with_outputs(&mut messages, job, &snapshot, items);
            if active && recovery::uncertain(&snapshot) {
                recovery_info = json!({"job":job,"interrupted":true,"stopping":state=="stopping"});
            }
        } else {
            messages.extend(items);
        }
    }
    steering::interleave(&mut messages, applied);
    tool_history::attach(&mut tx, &id, &mut messages).await?;
    inputs::append_files(&mut tx, &id, &mut messages, &mut queue).await?;
    for row in
        sqlx::query("SELECT * FROM open_decisions WHERE chat=? AND NOT interrupted ORDER BY seq")
            .bind(&id)
            .fetch_all(&mut *tx)
            .await?
    {
        pending.push(navigation::decision(&row)?);
    }
    let mut result = json!({"chat":chat,"messages":messages,"queue":queue,"pending":pending});
    if result["chat"]["paused"] == true
        && let Some(stop) = retry::automatic_stop(&mut tx, &id).await?
    {
        if result["chat"]["error"] == retry::FAILED {
            result["chat"]["error"] = Value::Null;
        }
        result["automaticStop"] = stop;
    }
    result["metrics"] = metrics;
    result["authors"] = Value::Object(authors);
    result["recovery"] = recovery_info;
    result["live"] = live;
    result["liveInput"] = json!(live_input && delivering.is_none() && queue.is_empty());
    result["delivering"] = json!(delivering);
    links::history(&mut tx, &a.user, &id, &mut result).await?;
    if let Some((prompt, ids)) = sqlx::query_as::<_, (String, String)>(
        "SELECT prompt,app_ids FROM assistant_drafts WHERE chat=?",
    )
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?
    {
        result["draft"] = json!({"prompt":prompt,"appIds":read_json(&ids)?});
    }
    tx.commit().await?;
    if let Some((job, outputs)) = backfill {
        recovery::timeline::schedule(app, a, job, outputs);
    }
    Ok(Json(result))
}

async fn create(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Json(body): Json<Value>,
) -> Reply {
    submit(app, actor, None, body).await
}
async fn send(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param(id): Param<String>,
    Json(body): Json<Value>,
) -> Reply {
    submit(app, actor, Some(id), body).await
}
async fn submit(app: App, a: Actor, chat: Option<String>, v: Value) -> Reply {
    enqueue(app, a, chat, v, Origin::Manual).await
}

enum Origin<'a> {
    Manual,
    Child(&'a str, &'a str, Option<&'a str>),
    Retry(&'a str),
}

// Only the two authenticated entry points below the HTTP layer may create
// relationships. A regular send cannot opt into the delegated path in JSON.
pub(crate) async fn submit_child(
    app: App,
    a: Actor,
    parent: String,
    kind: &str,
    message: Option<&str>,
    v: Value,
) -> Reply {
    if !matches!(kind, "consult" | "delegate")
        || (kind == "delegate" && !v["profileId"].is_string())
    {
        return Err(bad());
    }
    enqueue(app, a, None, v, Origin::Child(&parent, kind, message)).await
}

async fn enqueue(
    app: App,
    a: Actor,
    chat: Option<String>,
    mut v: Value,
    origin: Origin<'_>,
) -> Reply {
    let request = request_id(&v)?;
    let link = match origin {
        Origin::Child(parent, kind, message) => Some((parent, kind, message)),
        _ => None,
    };
    let fingerprint = match origin {
        Origin::Child(..) => providers::fingerprint(&json!(["child", link, v])),
        Origin::Retry(source) => providers::fingerprint(&json!(["retry", chat, source])),
        Origin::Manual => providers::fingerprint(&json!([chat, v])),
    };
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    if let Some((parent, kind, _)) = link {
        let area = sqlx::query_scalar::<_,Option<String>>(
            "SELECT m.area FROM chats c LEFT JOIN area_chats m ON m.chat=c.id WHERE c.id=? AND c.owner=?"
        ).bind(parent).bind(&a.user).fetch_one(&mut *tx).await?;
        if kind == "consult" && v["workspaceId"] != json!(area) {
            return Err(conflict("Рабочая область чата изменилась"));
        }
        v["workspaceId"] = json!(area);
        if kind == "delegate"
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM delegated_chats WHERE child=?)",
            )
            .bind(parent)
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(auth::denied());
        }
    }
    if let Some(original) = queue::replayed(&mut tx, &a.user, &request, &fingerprint).await? {
        return Ok(Json(json!({"id":original,"ok":true})));
    }
    if let Origin::Retry(source) = origin {
        v = retry::original(&mut tx, &a.user, chat.as_deref().ok_or_else(bad)?, source).await?;
    }
    let text = field(&v, "text", 524288)?;
    let fresh = v["freshSession"] == true;
    if fresh && chat.is_none() {
        return Err(bad());
    }
    let mode = match v["context"].as_str().unwrap_or("none") {
        m @ ("none" | "last" | "all") => m,
        _ => return Err(bad()),
    };
    let (chat, previous) = if let Some(chat) = chat {
        let previous =
            sqlx::query_scalar::<_, String>("SELECT selection FROM chats WHERE owner=? AND id=?")
                .bind(&a.user)
                .bind(&chat)
                .fetch_one(&mut *tx)
                .await?;
        (chat, Some(read_json(&previous)?))
    } else {
        (id(), None)
    };
    let tail=sqlx::query_scalar::<_,String>("SELECT selection FROM jobs WHERE chat=? AND state IN ('queued','starting','running','stopping') ORDER BY seq DESC LIMIT 1")
        .bind(&chat).fetch_optional(&mut *tx).await?;
    let effective = tail
        .as_deref()
        .map(read_json)
        .transpose()?
        .or_else(|| previous.clone())
        .filter(|p| p["connectionId"] != "");
    let choice = if v["connectionId"].is_null() {
        effective.clone().ok_or_else(bad)?
    } else {
        selection(&v)?
    };
    if let Some(profile) = choice["profileId"].as_str() {
        let raw =
            sqlx::query_scalar::<_, String>("SELECT data FROM profiles WHERE owner=? AND id=?")
                .bind(&a.user)
                .bind(profile)
                .fetch_one(&mut *tx)
                .await?;
        let p = read_json(&raw)?;
        if let Some((parent, "delegate", _)) = link {
            if p["mcpLaunch"] != true {
                return Err(auth::denied());
            }
            delegation::validate(&mut tx, parent, &v).await?;
        }
        if ["connectionId", "model", "effort"]
            .iter()
            .any(|k| choice[*k] != p[*k])
        {
            return Err(conflict("Профиль изменился. Выберите его заново."));
        }
    }
    if previous.is_none() {
        let title: String = link
            .and_then(|_| v["title"].as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(text)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(72)
            .collect();
        sqlx::query("INSERT INTO chats(id,owner,title,selection,updated) VALUES(?,?,?,?,?)")
            .bind(&chat)
            .bind(&a.user)
            .bind(title)
            .bind(choice.to_string())
            .bind(now())
            .execute(&mut *tx)
            .await?;
    } else if previous.as_ref().is_some_and(|p| p["connectionId"] == "") {
        // Consume an external draft only in the same transaction that queues
        // the user's first message. A rejected request leaves it editable.
        sqlx::query("DELETE FROM assistant_drafts WHERE chat=?")
            .bind(&chat)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE chats SET updated=?,selection=?,problem=NULL,paused=0 WHERE id=?")
            .bind(now())
            .bind(choice.to_string())
            .bind(&chat)
            .execute(&mut *tx)
            .await?;
    } else if tail.is_some() && retry::automatic_stop(&mut tx, &chat).await?.is_some() {
        // Adding to a paused queue is not consent to run its earlier commands.
        sqlx::query("UPDATE chats SET updated=? WHERE id=?")
            .bind(now())
            .bind(&chat)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query("UPDATE chats SET updated=?,problem=NULL,paused=0 WHERE id=?")
            .bind(now())
            .bind(&chat)
            .execute(&mut *tx)
            .await?;
    }
    areas::check_submit(&mut tx, &a.user, &chat, previous.is_none(), &v).await?;
    if let Some((parent, kind, message)) = link {
        sqlx::query("INSERT INTO chat_links(child,parent,kind,message) VALUES(?,?,?,?)")
            .bind(&chat)
            .bind(parent)
            .bind(kind)
            .bind(message)
            .execute(&mut *tx)
            .await?;
    }
    let changed = effective.is_some_and(|p| p != choice);
    let reason = if fresh {
        "Новый контекст после текущего запуска"
    } else if changed {
        "Смена исполнителя после текущего запуска"
    } else {
        "Ожидает запуска"
    };
    let job = id();
    let context = if fresh {
        format!("fresh:{mode}")
    } else {
        mode.to_owned()
    };
    sqlx::query("INSERT INTO jobs(id,chat,selection,text,context,state,reason) VALUES(?,?,?,?,?,'queued',?)")
        .bind(&job).bind(&chat).bind(choice.to_string()).bind(text).bind(context).bind(reason).execute(&mut *tx).await?;
    if let Some((_, "delegate", _)) = link {
        delegation::record(&mut tx, &chat, &job, &v).await?;
    }
    if let Origin::Retry(source) = origin {
        retry::bind(&mut tx, &job, source).await?;
    } else {
        inputs::bind(&mut tx, &a.user, &job, &v).await?;
    }
    let check_live_input = matches!(origin, Origin::Manual)
        && previous.is_some()
        && !changed
        && !fresh
        && mode == "none"
        && steering::stage(&mut tx, &chat, &job).await?;
    queue::record(&mut tx, &a.user, &request, &fingerprint, &chat).await?;
    tx.commit().await?;
    if check_live_input {
        app.feeds.interrupt(&chat);
    }
    app.wake.notify_one();
    Ok(Json(json!({"id":chat,"ok":true})))
}

async fn rename(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(id): Param<String>,
    Json(body): Json<Value>,
) -> Reply {
    if sqlx::query("UPDATE chats SET title=? WHERE owner=? AND id=?")
        .bind(field(&body, "title", 512)?.trim())
        .bind(a.user)
        .bind(id)
        .execute(&app.db)
        .await?
        .rows_affected()
        == 0
    {
        return Err(missing());
    }
    ok()
}
async fn dequeue(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param((id, job)): Param<(String, String)>,
) -> Reply {
    if sqlx::query(
        "UPDATE jobs SET state='cancelled' WHERE chat=? AND id=? AND state='queued'
       AND EXISTS (SELECT 1 FROM external_launches l WHERE l.job=jobs.id AND l.owner=?)",
    )
    .bind(&id)
    .bind(&job)
    .bind(&a.user)
    .execute(&app.db)
    .await?
    .rows_affected()
        == 1
    {
        app.wake.notify_one();
        return ok();
    }
    if sqlx::query("DELETE FROM jobs WHERE chat=? AND id=? AND state='queued' AND NOT EXISTS(SELECT 1 FROM live_inputs WHERE job=jobs.id) AND EXISTS(SELECT 1 FROM chats WHERE id=? AND owner=?)")
        .bind(&id).bind(job).bind(&id).bind(a.user).execute(&app.db).await?.rows_affected()==0{return Err(missing())}
    ok()
}
async fn remove(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(id): Param<String>,
) -> Reply {
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM jobs JOIN chats ON chats.id=jobs.chat
      WHERE chat=? AND owner=? AND state IN ('starting','running','stopping'))",
    )
    .bind(&id)
    .bind(&a.user)
    .fetch_one(&mut *tx)
    .await?;
    if active {
        return Err(conflict(
            "Сначала остановите агента и дождитесь подтверждения",
        ));
    }
    if sqlx::query("DELETE FROM chats WHERE id=? AND owner=?")
        .bind(id)
        .bind(a.user)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        == 0
    {
        return Err(missing());
    }
    tx.commit().await?;
    ok()
}
async fn stop(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(chat): Param<String>,
) -> Reply {
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    if sqlx::query("UPDATE chats SET paused=1 WHERE id=? AND owner=?")
        .bind(&chat)
        .bind(a.user)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        == 0
    {
        return Err(missing());
    }
    sqlx::query("UPDATE jobs SET state='stopping',stop_id=?,retry_at=0 WHERE chat=? AND state IN ('starting','running')")
        .bind(id()).bind(&chat).execute(&mut *tx).await?;
    tx.commit().await?;
    app.feeds.interrupt(&chat);
    app.wake.notify_one();
    ok()
}
async fn resume(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(chat): Param<String>,
) -> Reply {
    if sqlx::query("UPDATE chats SET paused=0,problem=NULL WHERE id=? AND owner=?")
        .bind(chat)
        .bind(a.user)
        .execute(&app.db)
        .await?
        .rows_affected()
        == 0
    {
        return Err(missing());
    }
    app.wake.notify_one();
    ok()
}
async fn dismiss(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param(chat): Param<String>,
    Json(body): Json<Value>,
) -> Reply {
    decisions::dismiss(&app.db, &actor, &chat, &body).await?;
    ok()
}

async fn respond(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(chat): Param<String>,
    Json(mut body): Json<Value>,
) -> Reply {
    let request = request_id(&body)?;
    let decision = field(&body, "decisionId", 256)?;
    let run = field(&body, "runId", 36)?;
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    let row = sqlx::query(
        "SELECT j.* FROM jobs j JOIN chats c ON c.id=j.chat
        WHERE j.chat=? AND c.owner=? AND j.id=? AND (j.state='running' OR
          (j.state='succeeded' AND j.session_id=c.session_id AND j.binding=c.binding))",
    )
    .bind(&chat)
    .bind(&a.user)
    .bind(run)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| conflict("Запуск сменился. Откройте актуальный запрос."))?;
    let snapshot = read_json(
        row.try_get::<Option<&str>, _>("snapshot")?
            .ok_or_else(bad)?,
    )?;
    if recovery::uncertain(&snapshot) {
        return Err(conflict("Сначала проверьте состояние запуска."));
    }
    if body["runId"] != row.get::<&str, _>("id")
        || !body["generation"].is_string()
        || body["generation"] != snapshot["generation"]
    {
        return Err(conflict("Запуск сменился. Откройте актуальный запрос."));
    }
    let question = entries(&snapshot, "pending")
        .find(|d| d["id"] == decision && d["revision"] == body["decisionRevision"])
        .ok_or_else(|| conflict("Вопрос изменился или уже закрыт"))?;
    if question["kind"] != body["response"]["kind"] {
        return Err(bad());
    }
    decisions::check_open(&mut tx, run, question, &body).await?;
    if question["delivery"] == "next_turn" {
        decisions::enqueue(&mut tx, &a, &row, question, &request, &body).await?;
        tx.commit().await?;
        app.wake.notify_one();
        return Ok(Json(json!({"state":"queued"})));
    }
    if question["delivery"] != "continue_run" || row.get::<&str, _>("state") != "running" {
        return Err(conflict("Запрос больше не активен"));
    }
    tx.commit().await?;
    body.as_object_mut().unwrap().remove("runId");
    body.as_object_mut().unwrap().remove("generation");
    body["expectedGeneration"] = snapshot["generation"].clone();
    body["expectedRevision"] = snapshot["revision"].clone();
    let agent = app
        .core
        .agent(&a.token, &read_json(row.get("binding"))?["provider"])?;
    let receipt = agent.respond(row.get("id"), &body).await?;
    if matches!(
        receipt["state"].as_str(),
        Some("rejected" | "superseded" | "unknown")
    ) {
        return Err(conflict("Провайдер не подтвердил ответ"));
    }
    app.feeds.interrupt(&chat);
    app.wake.notify_one();
    Ok(Json(receipt))
}
