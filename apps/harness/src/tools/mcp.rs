use super::*;
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

const CORE: &str = "hosty:core";
const WORKFLOW: &str = "harness:delegation";
const MAX_TARGETS: usize = 16; // Agent v2 limit per run, including Core.
const MAX_RULES: usize = 512;
// Core caps the authorization ceiling at 64 KiB. Reserve space for the
// configuration revision, worktree references and delegation workflow.
const MCP_BUDGET: usize = 60 * 1024;
const REFRESH: &str = "Список инструментов или правила изменились. Обновите настройки.";

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Ask,
    Run,
    Disabled,
}

#[derive(Serialize, Deserialize)]
struct Rule {
    mode: Mode,
    // Agent v2 requires a SHA-256 of the reviewed tool definition for automatic execution.
    definition: String,
}

#[derive(Serialize, Deserialize)]
struct Access {
    enabled: bool,
    identity: String,
    rules: BTreeMap<String, Rule>,
}

#[derive(Serialize, Deserialize, Default)]
struct Policy {
    default: Mode,
    targets: BTreeMap<String, Access>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Edit {
    revision: String,
    policy: Policy,
}

async fn read(app: &App, owner: &str) -> Result<(String, Policy)> {
    let saved: Option<(String, String)> =
        sqlx::query_as("SELECT revision,policy FROM mcp_settings WHERE owner=?")
            .bind(owner)
            .fetch_optional(&app.db)
            .await?;
    if let Some((revision, data)) = saved {
        return Ok((revision, serde_json::from_str(&data).map_err(|_| bad())?));
    }
    Ok(Default::default())
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 200 && !name.chars().any(char::is_control)
}

async fn write(db: &SqlitePool, owner: &str, edit: Edit) -> Result<String> {
    let policy = edit.policy;
    if policy.default == Mode::Disabled
        || policy.targets.len() > 200
        || policy.targets.iter().any(|(name, target)| {
            !valid_name(name)
                || !digest(&target.identity)
                || target.rules.len() > MAX_RULES
                || target
                    .rules
                    .iter()
                    .any(|(key, rule)| !valid_name(key) || !digest(&rule.definition))
        })
    {
        return Err(bad());
    }
    let data = serde_json::to_string(&policy).map_err(|_| bad())?;
    let revision = id();
    // Never let an old tab silently undo exceptions added by another editor.
    let result = if edit.revision.is_empty() {
        sqlx::query("INSERT INTO mcp_settings(owner,revision,policy) VALUES(?,?,?) ON CONFLICT(owner) DO NOTHING")
            .bind(owner).bind(&revision).bind(data).execute(db).await?
    } else {
        sqlx::query("UPDATE mcp_settings SET revision=?,policy=? WHERE owner=? AND revision=?")
            .bind(&revision)
            .bind(data)
            .bind(owner)
            .bind(edit.revision)
            .execute(db)
            .await?
    };
    if result.rows_affected() != 1 {
        return Err(conflict(REFRESH));
    }
    Ok(revision)
}

pub(super) async fn save(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Json(edit): Json<Edit>,
) -> Reply {
    let revision = write(&app.db, &actor.user, edit).await?;
    Ok(Json(json!({"revision":revision})))
}

async fn directory(app: &App) -> Result<Value> {
    let snapshot = app
        .bridge
        .service(Method::GET, "/app-directory", None)
        .await?;
    let agents = snapshot["agents"].clone();
    if !agents["revision"].is_string() || !agents["targets"].is_array() {
        return Err(providers::unavailable());
    }
    Ok(agents)
}

fn ready(target: &Value) -> Option<&Value> {
    target["interfaces"]
        .as_array()?
        .iter()
        .filter(|item| {
            item["key"].is_string() && item["readiness"] == "ready" && item["url"].is_string()
        })
        .min_by_key(|item| item["key"] != "default")
}

fn identity(target: &Value) -> String {
    providers::fingerprint(&json!([
        target["id"],
        target["installationId"],
        target["installedAt"],
        ready(target).map(|i| &i["key"])
    ]))
}

fn supports(capabilities: &Value, needs: &str) -> bool {
    capabilities["capabilities"]
        .as_array()
        .is_some_and(|caps| caps.iter().any(|cap| cap == needs))
}

// SHA-256 of JSON.stringify(tool) for the corresponding Hosty Agent v2
// workflowTools definition. The provider rechecks these before auto-allowing.
const DELEGATION: [(&str, &str, &str); 3] = [
    (
        "subagent_profiles",
        "Показать профили, которым можно делегировать работу.",
        "6367434ccf002d1e52f8dfd1a4d8abf1fd6063f0f5c5b1e6af16edf502e45340",
    ),
    (
        "subagent_spawn",
        "Создать дочерний чат и поставить задание выбранному профилю.",
        "6429200f0139ce926409cba7991c4424c3a415e101f7c3932ae7cc39de537e0b",
    ),
    (
        "subagent_status",
        "Проверить состояние и прочитать результат делегированного задания.",
        "6a89603a603b1be9fab80994a97ee3292894e03682d28cfe79b83d7914bdf4e7",
    ),
];

fn workflow_identity(installation: &str) -> String {
    providers::fingerprint(&json!([WORKFLOW, APP_ID, installation]))
}

fn workflow_catalog(installation: &str) -> Value {
    let tools: Vec<_> = DELEGATION.iter().map(|(name,description,definition)| {
        json!({"name":name,"description":description,"definition":definition,"group":"Делегирование"})
    }).collect();
    json!({"id":WORKFLOW,"name":"Harness · Делегирование","identity":workflow_identity(installation),
        "ready":true,"offered":true,"denied":[],"tools":tools})
}

fn workflow_selection(policy: &Policy, installation: &str) -> Option<Value> {
    let access = policy.targets.get(WORKFLOW)?;
    if !access.enabled || access.identity != workflow_identity(installation) {
        return None;
    }
    let mut tools = Vec::new();
    let mut rules = serde_json::Map::new();
    for (name, _, definition) in DELEGATION {
        // Workflow actions inherit automatic execution at the provider unless
        // an explicit ask rule is supplied. Materialize even inherited modes.
        let mode = match access.rules.get(name) {
            Some(rule) if rule.mode == Mode::Run && rule.definition != definition => Mode::Ask,
            Some(rule) => rule.mode,
            None => policy.default,
        };
        if mode == Mode::Disabled {
            continue;
        }
        tools.push(name);
        let rule = if mode == Mode::Run {
            json!({"mode":"run","definition":definition})
        } else {
            json!({"mode":"ask"})
        };
        rules.insert(name.to_owned(), rule);
    }
    (!tools.is_empty()).then(|| json!({"tools":tools,"policy":{"default":"ask","tools":rules}}))
}

pub(crate) async fn delegation_policy<'a>(
    db: impl sqlx::Executor<'a, Database = sqlx::Sqlite>,
    owner: &str,
    installation: &str,
) -> Result<Option<Value>> {
    let data: Option<String> = sqlx::query_scalar("SELECT policy FROM mcp_settings WHERE owner=?")
        .bind(owner)
        .fetch_optional(db)
        .await?;
    let Some(data) = data else { return Ok(None) };
    let policy = serde_json::from_str(&data).map_err(|_| bad())?;
    Ok(workflow_selection(&policy, installation))
}

#[derive(Default)]
struct Plan<'a> {
    entries: Vec<Value>,
    skipped: BTreeMap<&'a str, &'static str>,
}

// Core grants opt external sources in. Existing local opt-outs and exceptions
// bound to a different installation must never turn into implicit grants.
// Use the same stable set for the catalog and every executor.
fn plan<'a>(agents: &'a Value, policy: &Policy) -> Plan<'a> {
    let mut targets = BTreeMap::new();
    for target in agents["targets"].as_array().into_iter().flatten() {
        let (Some(id), Some(interface)) = (target["id"].as_str(), ready(target)) else {
            continue;
        };
        if id == WORKFLOW
            || target["offered"] != true
            || (id != CORE && !target["installationId"].is_string())
            || policy
                .targets
                .get(id)
                .is_some_and(|access| !access.enabled || access.identity != identity(target))
        {
            continue;
        }
        targets.insert((id != CORE, id), (target, interface));
    }
    let mut result = Plan::default();
    let mut bytes = br#"{"targets":[]}"#.len();
    for ((_, id), (target, interface)) in targets {
        if result.entries.len() >= MAX_TARGETS {
            result
                .skipped
                .insert(id, "Достигнут лимит в 16 источников на запуск.");
            continue;
        }
        let reference = if id == CORE {
            json!({"kind":"core"})
        } else {
            json!({"kind":"app","appId":id,"installationId":target["installationId"],"key":interface["key"]})
        };
        let mut rules = serde_json::Map::new();
        for (name, rule) in policy.targets.get(id).into_iter().flat_map(|a| &a.rules) {
            let mut item = json!({"mode":rule.mode});
            if rule.mode == Mode::Run {
                item["definition"] = json!(rule.definition);
            }
            rules.insert(name.clone(), item);
        }
        // Keep the provider's list consistent with Core's own enforcement.
        // Skip a whole source rather than dropping exceptions to fit the limit.
        for name in target["deniedTools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if valid_name(name) {
                rules.insert(name.to_owned(), json!({"mode":"disabled"}));
            }
        }
        if rules.len() > MAX_RULES {
            result
                .skipped
                .insert(id, "Превышен лимит в 512 правил на источник.");
            continue;
        }
        let entry = json!({"target":reference,"policy":{"default":policy.default,"tools":rules}});
        let size = entry.to_string().len() + 1;
        if bytes + size > MCP_BUDGET {
            result
                .skipped
                .insert(id, "Правила не помещаются в запрос к Core.");
            continue;
        }
        bytes += size;
        result.entries.push(entry);
    }
    result
}

fn selection(agents: &Value, capabilities: &Value, policy: &Policy) -> Vec<Value> {
    plan(agents, policy)
        .entries
        .into_iter()
        .filter(|entry| {
            supports(
                capabilities,
                if entry["target"]["kind"] == "core" {
                    "mcp.core"
                } else {
                    "mcp.apps"
                },
            )
        })
        .collect()
}

pub async fn attach_mcp(
    app: &App,
    actor: &Actor,
    capabilities: &Value,
    command: &mut Value,
) -> Result<()> {
    if !supports(capabilities, "mcp.core") && !supports(capabilities, "mcp.apps") {
        return Ok(());
    }
    // Read current grants and rules even on resume. The full tool catalogs
    // are only needed by the settings editor.
    let (agents, (_, policy)) = tokio::try_join!(directory(app), read(app, &actor.user))?;
    let targets = selection(&agents, capabilities, &policy);
    if !targets.is_empty() {
        command["mcp"] = json!({"targets":targets});
    }
    Ok(())
}

// A prepared PUT has an immutable digest, even after a busy response. New
// sources can wait for the next turn. Never retry with superseded rules.
pub(crate) async fn replay_allowed(app: &App, actor: &Actor, command: &Value) -> Result<bool> {
    let Some(entries) = command["mcp"]["targets"].as_array() else {
        return Ok(true);
    };
    let (agents, (_, policy)) = tokio::try_join!(directory(app), read(app, &actor.user))?;
    let current = plan(&agents, &policy);
    Ok(entries.iter().all(|entry| current.entries.contains(entry)))
}

#[derive(Deserialize)]
struct WireCatalog {
    tools: Vec<Box<RawValue>>,
}

// Core can escape non-ASCII characters, the agent hashes JSON.stringify(tool).
// Preserve key order and normalize the string escapes and insignificant spaces.
fn definition(raw: &str) -> Result<String> {
    let mut hash = Sha256::new();
    let mut bytes = raw.bytes().enumerate();
    while let Some((start, byte)) = bytes.next() {
        if byte == b'"' {
            loop {
                let (end, current) = bytes.next().ok_or_else(bad)?;
                match current {
                    b'\\' => {
                        bytes.next();
                    }
                    b'"' => {
                        let s: String =
                            serde_json::from_str(&raw[start..=end]).map_err(|_| bad())?;
                        hash.update(json!(s).to_string().as_bytes());
                        break;
                    }
                    _ => {}
                }
            }
        } else if !byte.is_ascii_whitespace() {
            hash.update([byte]);
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn parse_catalog(data: &str) -> Result<Vec<Value>> {
    let catalog: WireCatalog = serde_json::from_str(data).map_err(|_| providers::unavailable())?;
    let mut seen = HashSet::new();
    let mut tools = Vec::new();
    for raw in catalog.tools {
        let tool = read_json(raw.get())?;
        let name = tool["name"]
            .as_str()
            .filter(|s| valid_name(s))
            .ok_or_else(bad)?;
        if !seen.insert(name.to_owned()) {
            return Err(bad());
        }
        let definition = definition(raw.get())?;
        let metadata = &tool["_meta"]["io.hosty/core-tool"];
        let feature = &metadata["feature"];
        let group = feature["title"]
            .as_str()
            .or(feature["id"].as_str())
            .or_else(|| name.split_once('_').map(|pair| pair.0))
            .unwrap_or("Другие");
        tools.push(
            json!({"name":name,"description":tool["description"].as_str(),"group":group,
            "definition":definition,"permission":metadata["authority"]["appPermission"].as_str()}),
        );
    }
    Ok(tools)
}

fn apply_permissions(view: &mut Value, permissions: &Value) {
    // Core's tools/list includes operations that an assistant cannot call. Core checks
    // these grants on tools/call, independently of target approval and agent settings.
    let granted = permissions["granted"].as_array();
    if granted.is_none() {
        view["permissionsUnknown"] = json!(true);
    }
    if let Some(tools) = view["tools"].as_array_mut() {
        for tool in tools {
            if !tool["permission"].is_string() {
                tool["blocked"] = json!("Недоступно приложениям");
            } else if let Some(list) = granted {
                if !list.contains(&tool["permission"]) {
                    tool["blocked"] = json!(format!(
                        "В Core требуется {}",
                        tool["permission"].as_str().unwrap_or_default()
                    ));
                }
            } else {
                tool["blocked"] = json!("Права Harness в Core неизвестны");
            }
        }
    }
}

async fn inspect(
    app: &App,
    actor: &Actor,
    target: &Value,
    deadline: tokio::time::Instant,
) -> Value {
    let id = target["id"].as_str().unwrap_or("");
    let available = ready(target).is_some() && (id == CORE || target["installationId"].is_string());
    let mut view = json!({
        "id":id, "name":target["displayName"].as_str().unwrap_or(id),
        "identity":identity(target), "ready":available, "offered":target["offered"] == true,
        "denied":target["deniedTools"].as_array().cloned().unwrap_or_default()
    });
    if available
        && (id == CORE
            || !id.is_empty()
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                && id != "."
                && id != "..")
    {
        let path = format!("/mcp/catalog/{}", id.replace(':', "%3A"));
        if let Ok(Ok(data)) =
            tokio::time::timeout_at(deadline, app.bridge.catalog(&actor.token, &path)).await
            && let Ok(tools) = parse_catalog(&data)
        {
            view["tools"] = json!(tools);
        }
    }
    view
}

pub(super) async fn catalog(State(app): State<App>, Extension(actor): Extension<Actor>) -> Reply {
    let (revision, policy) = read(&app, &actor.user).await?;
    let agents = directory(&app).await?;
    let targets = agents["targets"]
        .as_array()
        .ok_or_else(providers::unavailable)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(19);
    let requests: Vec<_> = targets
        .iter()
        .map(|t| inspect(&app, &actor, t, deadline))
        .collect();
    let (mut catalog, permissions) = tokio::join!(
        stream::iter(requests).buffered(6).collect::<Vec<_>>(),
        tokio::time::timeout_at(
            deadline,
            app.bridge.service(Method::GET, "/permissions", None)
        ),
    );
    if let Some(core) = catalog.iter_mut().find(|t| t["id"] == CORE) {
        apply_permissions(
            core,
            &permissions.ok().and_then(Result::ok).unwrap_or_default(),
        );
    }
    let limits = plan(&agents, &policy).skipped;
    for view in &mut catalog {
        if let Some(reason) = view["id"].as_str().and_then(|id| limits.get(id)) {
            view["limit"] = json!(reason);
        }
    }
    if let Some(installation) = delegation::installation() {
        catalog.push(workflow_catalog(&installation));
    }
    Ok(Json(json!({
        "targets":catalog, "directory":agents["revision"],
        "revision":revision, "policy":policy
    })))
}

// Access can only be granted by an operator on Core's approval page. Preserve existing
// tool denials unless the operator explicitly requests review of one denied tool.
pub(super) async fn request_access(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Json(data): Json<Value>,
) -> Reply {
    let agents = directory(&app).await?;
    if data["directory"] != agents["revision"] {
        return Err(conflict(REFRESH));
    }
    let target = agents["targets"]
        .as_array()
        .and_then(|list| list.iter().find(|t| t["id"] == data["id"]))
        .ok_or_else(bad)?;
    let mut denied = target["deniedTools"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if let Some(name) = data["tool"].as_str() {
        if target["offered"] != true || !denied.iter().any(|item| item == name) {
            return Err(bad());
        }
        denied.retain(|item| item != name);
    } else if target["offered"] == true {
        return Err(bad());
    }
    let body = json!({"assistantAccess":{"assistantId":APP_ID,"revision":agents["revision"],"requestId":id(),
        "targets":[{"targetId":target["id"],"enabled":true,"deniedTools":denied}]}});
    let path = format!("/api/internal/apps/{APP_ID}/installations");
    let mut request = app
        .bridge
        .identity(&actor.token, Method::POST, &path, Some(&body))
        .await?;
    if request["status"] == "draft" {
        let key = request["id"]
            .as_str()
            .filter(|id| {
                !id.is_empty()
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
            })
            .ok_or_else(bad)?;
        request = app
            .bridge
            .identity(
                &actor.token,
                Method::POST,
                &format!("{path}/{key}/submit"),
                Some(&json!({})),
            )
            .await?;
    }
    let url = request["approvalUrl"]
        .as_str()
        .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
        .ok_or_else(providers::unavailable)?;
    Ok(Json(json!({"approvalUrl":url})))
}
