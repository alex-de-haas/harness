//! Agent v2 consumer workflow. Native provider subagents are independent of
//! these operator-approved child chats. No arbitrary MCP caller can pick a user,
//! connection, workspace or parent by including it in a tool argument.
use super::*;
use auth::Actor;
use axum::{
    body::Bytes,
    extract::{Path as Param, State},
    http::HeaderMap,
};
use reqwest::Method;
use sha2::{Digest, Sha256};
use sqlx::{Row, SqliteConnection};

mod profiles;
mod start;
pub(crate) use start::{prepare, start_run};
#[cfg(test)]
mod tests;

const LIMIT: usize = 1024 * 1024;
const REVOKED: &str = "Профиль удалён, изменён или больше не доступен через MCP";
const CONNECTION_REVOKED: &str = "Доступ MCP к подключению изменён или отозван";
pub(crate) const CONTINUATION_REVOKED: &str = "Условия продолжения сессии MCP изменились";

pub fn routes() -> Router<App> {
    Router::new().route(
        "/api/agent-sessions/v1/sessions/{chat}/workflow",
        post(dispatch),
    )
}

#[cfg(not(test))]
pub(crate) fn installation() -> Option<String> {
    env::var("HOSTY_APP_INSTALLATION_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

#[cfg(test)]
pub(crate) fn installation() -> Option<String> {
    Some("fixture-harness".into())
}

fn same_provider(a: &Value, b: &Value) -> bool {
    ["appId", "installationId", "key"]
        .into_iter()
        .all(|k| a[k].is_string() && a[k] == b[k])
        && a["implementationId"] == b["implementationId"]
}

// The SDK requires an integer revision that round-trips exactly in JavaScript.
pub(crate) fn revision(profile: &str) -> i64 {
    let digest = Sha256::digest(profile.as_bytes());
    1 + (u64::from_be_bytes(digest[..8].try_into().unwrap()) >> 12) as i64
}

// Neither relaxing a rule after admission nor changing it while a callback
// is in flight authorizes a tool beyond the two policies' intersection.
async fn require_tool<'a>(
    db: impl sqlx::Executor<'a, Database = sqlx::Sqlite>,
    owner: &str,
    installation: &str,
    workflow: &Value,
    action: &str,
) -> Result<()> {
    let rule = &workflow["policy"]["tools"][action];
    if !workflow["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|tool| tool == action))
        || !matches!(rule["mode"].as_str(), Some("run" | "ask"))
    {
        return Err(auth::denied());
    }
    let policy = tools::workflow_policy(db, owner, installation, None)
        .await?
        .ok_or_else(auth::denied)?;
    let live = &policy["policy"]["tools"][action];
    if !live.is_object() || (rule["mode"] == "run" && rule != live) {
        return Err(auth::denied());
    }
    Ok(())
}

pub(crate) async fn validate(db: &mut SqliteConnection, parent: &str, v: &Value) -> Result<()> {
    // Inside enqueue's BEGIN IMMEDIATE. Even a provider racing a stop,
    // a profile edit or another spawn cannot bypass the admission checks.
    let parent_job = api::field(v, "parentJob", 36)?;
    let (raw,owner,workflow): (String,String,String)=sqlx::query_as("SELECT p.data,c.owner,w.workflow FROM jobs j JOIN chats c ON c.id=j.chat
        JOIN workflow_admissions w ON w.job=j.id
        JOIN profiles p ON p.owner=c.owner WHERE j.chat=? AND j.id=? AND j.state IN ('starting','running')
        AND p.id=? AND NOT EXISTS(SELECT 1 FROM delegated_chats WHERE child=c.id)")
        .bind(parent).bind(parent_job).bind(api::field(v,"profileId",64)?)
        .fetch_optional(&mut *db).await?.ok_or_else(auth::denied)?;
    if v["profileRevision"] != revision(&raw) || read_json(&raw)?["mcpLaunch"] != true {
        return Err(conflict(REVOKED));
    }
    require_tool(
        &mut *db,
        &owner,
        &installation().ok_or_else(auth::denied)?,
        &read_json(&workflow)?,
        "subagent_spawn",
    )
    .await?;
    let full:bool=sqlx::query_scalar("SELECT (SELECT count(*) FROM delegated_chats WHERE parent_job=?)>=8
        OR (SELECT count(DISTINCT d.child) FROM assignment_turns d JOIN jobs j ON j.id=d.job JOIN chats c ON c.id=d.child
          WHERE c.owner=(SELECT owner FROM chats WHERE id=?) AND j.state IN ('queued','starting','running','stopping'))>=16")
        .bind(parent_job).bind(parent).fetch_one(db).await?;
    if full {
        return Err(conflict("Достигнут лимит дочерних заданий"));
    }
    Ok(())
}

pub(crate) async fn record(
    db: &mut SqliteConnection,
    child: &str,
    job: &str,
    v: &Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO delegated_chats(child,job,parent_job,profile,revision) VALUES(?,?,?,?,?)",
    )
    .bind(child)
    .bind(job)
    .bind(api::field(v, "parentJob", 36)?)
    .bind(api::field(v, "profileId", 64)?)
    .bind(v["profileRevision"].as_i64().ok_or_else(bad)?)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn check_assignment(db: &SqlitePool, job: &str) -> Result<()> {
    let result: Option<(i64, Option<String>, Option<bool>, bool)> = sqlx::query_as(
        "SELECT d.revision,p.data,NULL,0 FROM delegated_chats d JOIN chats c ON c.id=d.child
         LEFT JOIN profiles p ON p.id=d.profile AND p.owner=c.owner
         JOIN assignment_turns a ON a.child=d.child WHERE a.job=?
         UNION ALL SELECT l.revision,p.data,CASE WHEN l.profile='' THEN EXISTS(
           SELECT 1 FROM external_direct_launches x JOIN jobs j ON j.id=x.job
           JOIN external_connection_access a ON a.connection_id=x.connection_id AND a.owner=l.owner
           WHERE x.job=l.job AND a.revision=x.binding_revision
             AND json_extract(j.selection,'$.connectionId')=x.connection_id
             AND json_extract(j.selection,'$.profileId') IS NULL
         ) END,EXISTS(SELECT 1 FROM external_continuations WHERE job=l.job)
         FROM external_launches l LEFT JOIN profiles p ON p.id=l.profile AND p.owner=l.owner WHERE l.job=?",
    )
    .bind(job).bind(job)
    .fetch_optional(db)
    .await?;
    if let Some((approved, raw, direct, continuation)) = result {
        if continuation {
            external::check_continuation(db, job).await?;
        }
        if let Some(allowed) = direct {
            return if allowed {
                Ok(())
            } else {
                Err(conflict(CONNECTION_REVOKED))
            };
        }
        let raw = raw.ok_or_else(|| conflict(REVOKED))?;
        if revision(&raw) != approved || read_json(&raw)?["mcpLaunch"] != true {
            return Err(conflict(REVOKED));
        }
    }
    Ok(())
}

async fn authorize(
    app: &App,
    session: &str,
    headers: &HeaderMap,
    bytes: &[u8],
    body: &Value,
) -> Result<(Actor, String)> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| v.starts_with("hosty_provider.2.") && v.len() <= 32768)
        .ok_or_else(auth::unauthorized)?;
    let installation = installation().ok_or_else(auth::denied)?;
    let check = json!({"kind":"agent-sessions","key":"default","operation":"session.workflow",
        "token":token,"method":"POST","path":format!("/sessions/{session}/workflow"),
        "bodyHash":format!("{:x}",Sha256::digest(bytes))});
    let invocation = app
        .bridge
        .service(Method::POST, "/provider/introspect-v2", Some(&check))
        .await?;
    let agent = &body["agent"];
    if invocation["version"] != 2
        || invocation["hostRole"] != "host.admin"
        || !invocation["principalId"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
        || !invocation["resourceIds"]
            .as_array()
            .is_some_and(Vec::is_empty)
        || invocation["callerAppId"] != APP_ID
        || invocation["callerInstallation"] != installation
        || invocation["operation"] != "session.workflow"
        || invocation["kind"] != "agent-sessions"
        || invocation["key"] != "default"
        || !invocation["implementationId"].is_null()
        || !body["source"].is_null()
        || !agent.is_object()
        || invocation["agentExecution"] != *agent
    {
        return Err(auth::denied());
    }
    let owner = api::field(&invocation, "userId", 256)?;
    let row=sqlx::query("SELECT j.chat,j.binding,w.workflow FROM jobs j JOIN chats c ON c.id=j.chat
        JOIN workflow_admissions w ON w.job=j.id
        WHERE c.owner=? AND j.id=? AND j.session_id=? AND j.command IS NOT NULL
        AND j.state IN ('starting','running') AND NOT EXISTS(SELECT 1 FROM delegated_chats WHERE child=c.id)")
        .bind(owner).bind(api::field(agent,"runId",36)?).bind(api::field(agent,"sessionId",36)?)
        .fetch_optional(&app.db).await?.ok_or_else(auth::denied)?;
    let binding = read_json(row.get("binding"))?;
    let workflow = read_json(row.get("workflow"))?;
    let action = api::field(body, "action", 64)?.replace('-', "_");
    if !same_provider(&binding["provider"], &agent["provider"])
        || workflow["sessionId"] != session
        || workflow["executor"]
            != json!({"appId":APP_ID,"installationId":installation,"key":"default"})
    {
        return Err(auth::denied());
    }
    require_tool(&app.db, owner, &installation, &workflow, &action).await?;
    // The short-lived callback is never a user credential. Use the same
    // revalidated actor as the local worker to enqueue the child.
    let grant = app
        .credentials
        .lock()
        .await
        .get(owner)
        .cloned()
        .ok_or_else(auth::unauthorized)?;
    let (actor, _) = auth::verify(app, &grant).await?;
    if actor.user != owner {
        return Err(auth::denied());
    }
    Ok((actor, row.get("chat")))
}

async fn dispatch(
    State(app): State<App>,
    Param(chat): Param<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Response {
    match workflow(&app, &chat, &headers, &bytes).await {
        Ok(data) => Json(data).into_response(),
        Err(Problem(status, message)) => {
            let code = match status {
                StatusCode::CONFLICT => "state_conflict",
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "permission_denied",
                StatusCode::NOT_FOUND => "not_found",
                StatusCode::BAD_REQUEST => "invalid_input",
                _ => "provider_unavailable",
            };
            (
                status,
                Json(json!({"error":{"code":code,"message":message}})),
            )
                .into_response()
        }
    }
}

async fn workflow(app: &App, chat: &str, headers: &HeaderMap, bytes: &[u8]) -> Result<Value> {
    if bytes.len() > LIMIT || Uuid::parse_str(chat).is_err() {
        return Err(bad());
    }
    let body: Value = serde_json::from_slice(bytes).map_err(|_| bad())?;
    let input = &body["input"];
    if !input.is_object() {
        return Err(bad());
    }
    let (actor, parent) = authorize(app, chat, headers, bytes, &body).await?;
    match body["action"].as_str() {
        Some("profile-list") => profiles::list(app, &actor.user, input).await,
        Some("profile-options") => profiles::options(app, &actor, input).await,
        Some("skill-list") => profiles::skills(app, input).await,
        Some("profile-create" | "profile-edit") => {
            profiles::save(app, &actor, api::field(&body["agent"], "runId", 36)?, &body).await
        }
        Some("subagent-profiles") => profiles(app, &actor.user).await,
        Some("subagent-spawn") => {
            spawn(
                app,
                actor,
                &parent,
                api::field(&body["agent"], "runId", 36)?,
                input,
            )
            .await
        }
        Some("subagent-status") => status(app, &actor.user, &parent, input).await,
        _ => Err(bad()),
    }
}

async fn profiles(app: &App, owner: &str) -> Result<Value> {
    let rows=sqlx::query_scalar::<_, String>("SELECT data FROM profiles WHERE owner=? AND json_extract(data,'$.mcpLaunch')=1 ORDER BY rowid LIMIT 501")
        .bind(owner).fetch_all(&app.db).await?;
    let mut list = Vec::new();
    for raw in rows.iter().take(500) {
        let p = read_json(raw)?;
        if p["mcpLaunch"] == true {
            list.push(json!({"profileId":p["id"],"profileRevision":revision(raw),"name":p["name"],"model":p["model"]}));
        }
    }
    Ok(json!({"profiles":list,"truncated":rows.len()>500}))
}

async fn spawn(app: &App, actor: Actor, chat: &str, job: &str, input: &Value) -> Result<Value> {
    let id = api::field(input, "profileId", 64)?;
    let prompt = api::field(input, "prompt", 128000)?;
    if prompt.chars().count() > 32000 {
        return Err(bad());
    }
    if input.get("title").is_some() && api::field(input, "title", 800)?.chars().count() > 200 {
        return Err(bad());
    }
    let raw = sqlx::query_scalar::<_, String>("SELECT data FROM profiles WHERE id=? AND owner=?")
        .bind(id)
        .bind(&actor.user)
        .fetch_optional(&app.db)
        .await?
        .ok_or_else(auth::denied)?;
    let profile = read_json(&raw)?;
    if profile["mcpLaunch"] != true || input["profileRevision"] != revision(&raw) {
        return Err(conflict(REVOKED));
    }
    let v = json!({"requestId":api::request_id(input)?,"profileId":id,"profileRevision":revision(&raw),"parentJob":job,
        "text":prompt,"title":input["title"],"connectionId":profile["connectionId"],"model":profile["model"],"effort":profile["effort"]});
    let child = api::submit_child(app.clone(), actor, chat.into(), "delegate", None, v)
        .await?
        .0;
    Ok(json!({"childSessionId":child["id"],"accepted":true}))
}

async fn status(app: &App, owner: &str, parent: &str, input: &Value) -> Result<Value> {
    let child = input
        .get("childSessionId")
        .map(|_| api::field(input, "childSessionId", 36))
        .transpose()?;
    let rows = sqlx::query(
        "SELECT d.child,COALESCE(j.state,'cancelled') state,j.snapshot,
        EXISTS(SELECT 1 FROM assignment_turns a JOIN open_decisions o ON o.id=a.job
          WHERE a.child=d.child) AS pending,j.reason
        FROM chat_links l JOIN delegated_chats d ON d.child=l.child JOIN chats c ON c.id=d.child
        LEFT JOIN jobs j ON j.chat=d.child AND j.seq=(
            SELECT max(t.seq) FROM assignment_turns a JOIN jobs t ON t.id=a.job WHERE a.child=d.child)
        WHERE l.parent=? AND l.kind='delegate' AND c.owner=? AND (? IS NULL OR d.child=?)
        ORDER BY d.rowid DESC LIMIT 33",
    )
    .bind(parent)
    .bind(owner)
    .bind(child)
    .bind(child)
    .fetch_all(&app.db)
    .await?;
    if child.is_some() && rows.is_empty() {
        return Err(missing());
    }
    let mut children = Vec::new();
    for row in rows.iter().take(32) {
        let state = row.get::<&str, _>("state");
        let mut item = json!({"childSessionId":row.get::<&str,_>("child"),"state":state,
            "needsAttention":row.get::<Option<i64>,_>("pending").unwrap_or_default()>0});
        if state == "queued" {
            item["reason"] = json!(row.get::<&str, _>("reason"));
        }
        if state == "succeeded"
            && let Some(data) = row.get::<Option<&str>, _>("snapshot")
        {
            let answer = api::answer(&read_json(data)?);
            // Bound even JSON-escaped replies, leaving space for the envelope.
            let max = if child.is_some() { 32000 } else { 4000 };
            let text: String = answer.chars().take(max).collect();
            item["truncated"] = json!(text.len() != answer.len());
            item["result"] = json!(text);
        }
        children.push(item);
    }
    Ok(json!({"children":children,"truncated":rows.len()>32}))
}
