use super::*;
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

const CORE: &str = "hosty:core";
const WORKFLOW: &str = "harness:delegation";
const PROFILES: &str = "harness:profiles";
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
        let mut policy: Policy = serde_json::from_str(&data).map_err(|_| bad())?;
        // Core owns all grants except the two local chat workflows.
        policy
            .targets
            .retain(|name, _| matches!(name.as_str(), WORKFLOW | PROFILES));
        return Ok((revision, policy));
    }
    Ok(Default::default())
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.encode_utf16().count() <= 256
        && !name.chars().any(char::is_control)
}

async fn write(db: &SqlitePool, owner: &str, edit: Edit) -> Result<String> {
    let policy = edit.policy;
    if policy.default == Mode::Disabled
        || policy.targets.iter().any(|(name, target)| {
            !matches!(name.as_str(), WORKFLOW | PROFILES)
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Source {
    target_id: String,
    installation_id: Option<String>,
    key: String,
    display_name: String,
    ready: bool,
    enabled: bool,
    revision: String,
    enabled_tools: Vec<String>,
}

fn valid_target(id: &str) -> bool {
    id == CORE
        || (valid_name(id)
            && id != "."
            && id != ".."
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)))
}

impl Source {
    fn identity(&self) -> String {
        providers::fingerprint(&json!([self.target_id, self.installation_id, self.key]))
    }

    fn reference(&self) -> Value {
        if self.target_id == CORE {
            json!({"kind":"core"})
        } else {
            json!({"kind":"app", "appId":self.target_id,
                "installationId":self.installation_id, "key":self.key})
        }
    }
}

// Reading this small snapshot never probes MCP endpoints or provider catalogs.
async fn directory(app: &App, actor: &Actor) -> Result<Vec<Source>> {
    let path = format!("/api/internal/apps/{APP_ID}/mcp/sources");
    let mut snapshot = app
        .bridge
        .identity(&actor.token, Method::GET, &path, None)
        .await?;
    let data = snapshot
        .get_mut("sources")
        .map(Value::take)
        .ok_or_else(providers::unavailable)?;
    let mut sources: Vec<Source> =
        serde_json::from_value(data).map_err(|_| providers::unavailable())?;
    let mut seen = HashSet::new();
    for source in &mut sources {
        if !valid_target(&source.target_id)
            || !valid_name(&source.key)
            || !seen.insert((source.target_id.clone(), source.key.clone()))
            || source.revision.trim().is_empty()
            || source.target_id == CORE && source.key != "default"
            || source.target_id != CORE
                && !source.installation_id.as_deref().is_some_and(valid_name)
            || source.enabled_tools.iter().any(|name| !valid_name(name))
        {
            return Err(providers::unavailable());
        }
        source.enabled_tools.sort_unstable();
        source.enabled_tools.dedup();
    }
    sources.sort_by(|a, b| {
        (a.target_id != CORE, &a.target_id, &a.key).cmp(&(
            b.target_id != CORE,
            &b.target_id,
            &b.key,
        ))
    });
    Ok(sources)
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

const PROFILE_TOOLS: [(&str, &str, &str); 5] = [
    (
        "profile_list",
        "Получить список доступных профилей. По ID можно прочитать настройки профиля, открытого для редактирования.",
        "690722b9821659294db453438f9ee3a2491602dd71ea86502dd61600b2790d3c",
    ),
    (
        "profile_options",
        "Показать разрешённые для прямого запуска подключения, модели и уровни рассуждения.",
        "3bd83c2c870e6c4b95d2b96ab63b803ad1c4b6a131b63d5f58661541199f01a7",
    ),
    (
        "skill_list",
        "Получить названия и идентификаторы установленных навыков для профиля.",
        "b3f0f241bb073a2bef0c162c6e566934b2cf525f3db7b8205b8b172b3c3e1c22",
    ),
    (
        "profile_create",
        "Создать профиль в настройках без разрешения на запуск агентами.",
        "6826995ad0cd305d6edacf50ad3d6281cee6c014cf95e530cd33b9aaa0cbe066",
    ),
    (
        "profile_edit",
        "Изменить выбранные поля профиля. После изменения владелец должен заново разрешить запуск через MCP.",
        "63f70f2efb3f05238970946daa8cecc4d5b4950eeea05d94af293a16abe987f5",
    ),
];

struct Workflow {
    id: &'static str,
    title: &'static str,
    capability: &'static str,
    tools: &'static [(&'static str, &'static str, &'static str)],
}

const WORKFLOWS: [Workflow; 2] = [
    Workflow {
        id: WORKFLOW,
        title: "Делегирование",
        capability: "workflow.subagents",
        tools: &DELEGATION,
    },
    Workflow {
        id: PROFILES,
        title: "Управление профилями",
        capability: "workflow.profile-management",
        tools: &PROFILE_TOOLS,
    },
];

impl Workflow {
    fn identity(&self, installation: &str) -> String {
        providers::fingerprint(&json!([self.id, APP_ID, installation]))
    }

    fn catalog(&self, installation: &str) -> Value {
        let tools: Vec<_> = self.tools.iter().map(|(name,description,definition)| {
            json!({"name":name,"description":description,"definition":definition,"group":self.title})
        }).collect();
        json!({"id":self.id,"name":format!("Harness · {}",self.title),"identity":self.identity(installation),
            "ready":true,"key":"default","tools":tools})
    }
}

pub(crate) fn workflow_supported(workflow: &Value, supported: &Value) -> bool {
    workflow["tools"].as_array().is_some_and(|tools| {
        !tools.is_empty()
            && tools.iter().all(|tool| {
                WORKFLOWS.iter().any(|group| {
                    group.tools.iter().any(|&(name, _, _)| tool == name)
                        && supported
                            .as_array()
                            .is_some_and(|caps| caps.iter().any(|c| c == group.capability))
                })
            })
    })
}

fn workflow_selection(
    policy: &Policy,
    installation: &str,
    capabilities: Option<&Value>,
) -> Option<Value> {
    let mut tools = Vec::new();
    let mut rules = serde_json::Map::new();
    for group in WORKFLOWS {
        let Some(access) = policy.targets.get(group.id) else {
            continue;
        };
        if !access.enabled
            || access.identity != group.identity(installation)
            || capabilities.is_some_and(|caps| !supports(caps, group.capability))
        {
            continue;
        }
        for &(name, _, definition) in group.tools {
            // Workflow actions inherit automatic execution at the provider unless
            // an explicit ask rule is supplied. Materialize even inherited modes.
            let mode = match access.rules.get(name) {
                Some(rule) if rule.mode == Mode::Run && rule.definition != definition => Mode::Ask,
                Some(rule) => rule.mode,
                None if group.id == PROFILES => Mode::Ask,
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
    }
    (!tools.is_empty()).then(|| json!({"tools":tools,"policy":{"default":"ask","tools":rules}}))
}

pub(crate) async fn workflow_policy<'a>(
    db: impl sqlx::Executor<'a, Database = sqlx::Sqlite>,
    owner: &str,
    installation: &str,
    capabilities: Option<&Value>,
) -> Result<Option<Value>> {
    let data: Option<String> = sqlx::query_scalar("SELECT policy FROM mcp_settings WHERE owner=?")
        .bind(owner)
        .fetch_optional(db)
        .await?;
    let Some(data) = data else { return Ok(None) };
    let policy = serde_json::from_str(&data).map_err(|_| bad())?;
    Ok(workflow_selection(&policy, installation, capabilities))
}

#[derive(Default)]
struct Plan {
    entries: Vec<(Value, String)>,
    skipped: BTreeMap<String, &'static str>,
}

// Core is authoritative for modes and definition bindings. Pin the exact
// reviewed names as an upper bound and never copy automatic defaults into
// a provider command. New grants can take effect on the next turn.
fn plan(sources: &[Source]) -> Plan {
    let mut result = Plan::default();
    let mut bytes = br#"{"targets":[]}"#.len();
    for source in sources {
        if !source.ready || !source.enabled || source.enabled_tools.is_empty() {
            continue;
        }
        let entry = json!({"target":source.reference(), "tools":source.enabled_tools});
        let size = entry.to_string().len() + 1;
        let limit = if result.entries.len() >= MAX_TARGETS {
            Some("Достигнут лимит в 16 источников на запуск.")
        } else if source.enabled_tools.len() > 1000 || bytes + size > MCP_BUDGET {
            Some("Список инструментов не помещается в запрос к Core.")
        } else {
            None
        };
        if let Some(reason) = limit {
            result.skipped.insert(source.identity(), reason);
            continue;
        }
        bytes += size;
        result.entries.push((entry, source.revision.clone()));
    }
    result
}

fn selection(plan: Plan, capabilities: &Value) -> (Vec<Value>, Vec<String>) {
    plan.entries
        .into_iter()
        .filter(|(entry, _)| {
            supports(
                capabilities,
                if entry["target"]["kind"] == "core" {
                    "mcp.core"
                } else {
                    "mcp.apps"
                },
            )
        })
        .unzip()
}

pub async fn attach_mcp(
    app: &App,
    actor: &Actor,
    capabilities: &Value,
    command: &mut Value,
) -> Result<Option<String>> {
    if !supports(capabilities, "mcp.core") && !supports(capabilities, "mcp.apps") {
        return Ok(None);
    }
    let sources = match directory(app, actor).await {
        // Keep plain chat usable on older Core and after permission revocation.
        // Never translate old target-wide grants into reviewed per-tool access.
        Err(Problem(StatusCode::NOT_FOUND | StatusCode::FORBIDDEN, _)) => return Ok(None),
        other => other?,
    };
    let (targets, revisions) = selection(plan(&sources), capabilities);
    if targets.is_empty() {
        return Ok(None);
    }
    command["mcp"] = json!({"targets":targets});
    Ok(Some(providers::fingerprint(&json!(revisions))))
}

pub(crate) async fn replay_allowed(
    app: &App,
    actor: &Actor,
    job: &str,
    command: &Value,
) -> Result<bool> {
    let Some(entries) = command["mcp"]["targets"].as_array() else {
        return Ok(command.get("mcp").is_none());
    };
    let saved: Option<String> = sqlx::query_scalar("SELECT digest FROM mcp_admissions WHERE job=?")
        .bind(job)
        .fetch_optional(&app.db)
        .await?;
    let Some(saved) = saved else {
        return Ok(false);
    };
    let sources = match directory(app, actor).await {
        Err(Problem(StatusCode::NOT_FOUND | StatusCode::FORBIDDEN, _)) => return Ok(false),
        other => other?,
    };
    let current = plan(&sources);
    let mut revisions = Vec::new();
    for entry in entries {
        let Some((_, revision)) = current
            .entries
            .iter()
            .find(|(candidate, _)| candidate == entry)
        else {
            return Ok(false);
        };
        revisions.push(revision);
    }
    // A changed mode (ask/run) can leave the list of enabled names identical.
    Ok(saved == providers::fingerprint(&json!(revisions)))
}

// The editor echoes Core's installation-bound marker. It is not the local
// workflow's full SHA-256 tool definition (Core may send a shorter digest).
fn review_digest(value: &str) -> bool {
    matches!(value.len(), 32 | 64) && value.bytes().all(|c| c.is_ascii_hexdigit())
}

fn parse_catalog(data: &Value) -> Result<Vec<Value>> {
    let mut seen = HashSet::new();
    let mut tools = Vec::new();
    for item in data["tools"]
        .as_array()
        .ok_or_else(providers::unavailable)?
    {
        let name = item["name"]
            .as_str()
            .filter(|s| valid_name(s))
            .ok_or_else(bad)?;
        let tool = &item["definition"];
        if !seen.insert(name)
            || tool["name"] != name
            || !item["digest"].as_str().is_some_and(review_digest)
            || !matches!(item["mode"].as_str(), Some("run" | "ask" | "disabled"))
            || !item["isNew"].is_boolean()
            || item["isNew"] == true && item["mode"] != "disabled"
        {
            return Err(bad());
        }
        let feature = &tool["_meta"]["io.hosty/core-tool"]["feature"];
        let group = feature["title"]
            .as_str()
            .or(feature["id"].as_str())
            .or_else(|| name.split_once('_').map(|pair| pair.0))
            .unwrap_or("Другие");
        tools.push(
            json!({"name":name, "description":tool["description"].as_str(), "group":group,
            "definition":item["digest"], "mode":item["mode"], "isNew":item["isNew"]}),
        );
    }
    Ok(tools)
}

async fn inspect(
    app: &App,
    actor: &Actor,
    source: &Source,
    deadline: tokio::time::Instant,
) -> Value {
    let mut view = json!({
        "id":source.target_id, "name":source.display_name, "key":source.key,
        "identity":source.identity(), "ready":false, "tools":[]
    });
    if source.ready {
        let path = format!("/mcp/tools/{}", source.target_id.replace(':', "%3A"));
        if let Ok(Ok(data)) = tokio::time::timeout_at(
            deadline,
            app.bridge.catalog(&actor.token, &path, &source.key),
        )
        .await
            && let Ok(tools) = parse_catalog(&data)
        {
            view["ready"] = json!(true);
            view["tools"] = json!(tools);
        }
    }
    view
}

pub(super) async fn catalog(State(app): State<App>, Extension(actor): Extension<Actor>) -> Reply {
    let (revision, policy) = read(&app, &actor.user).await?;
    let sources = directory(&app, &actor).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(22);
    let requests: Vec<_> = sources
        .iter()
        .map(|t| inspect(&app, &actor, t, deadline))
        .collect();
    let mut catalog = stream::iter(requests).buffered(6).collect::<Vec<_>>().await;
    let limits = plan(&sources).skipped;
    for view in &mut catalog {
        if let Some(reason) = view["identity"].as_str().and_then(|id| limits.get(id)) {
            view["limit"] = json!(reason);
        }
    }
    if let Some(installation) = delegation::installation() {
        catalog.extend(WORKFLOWS.iter().map(|group| group.catalog(&installation)));
    }
    Ok(Json(
        json!({"targets":catalog, "revision":revision, "policy":policy}),
    ))
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ToolChange {
    target_id: String,
    key: String,
    name: String,
    digest: String,
    mode: Mode,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Review {
    request_id: Uuid,
    changes: Vec<ToolChange>,
}

fn valid_request(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

pub(super) async fn request_access(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Json(data): Json<Value>,
) -> Reply {
    let review: Review = serde_json::from_value(data).map_err(|_| bad())?;
    if review.changes.is_empty()
        || review.changes.len() > 5000
        || review.changes.iter().any(|change| {
            !valid_target(&change.target_id)
                || !valid_name(&change.key)
                || !valid_name(&change.name)
                || !review_digest(&change.digest)
        })
    {
        return Err(bad());
    }
    let body =
        json!({"mcpTools":{"requestId":review.request_id.to_string(), "changes":review.changes}});
    let path = format!("/api/internal/apps/{APP_ID}/installations");
    let mut request = app
        .bridge
        .identity(&actor.token, Method::POST, &path, Some(&body))
        .await?;
    let key = request["id"]
        .as_str()
        .filter(|id| valid_request(id))
        .ok_or_else(bad)?
        .to_owned();
    if request["status"] == "draft" {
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
    Ok(Json(json!({"approvalUrl":url, "id":key})))
}

pub(super) async fn access_status(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param(key): Param<String>,
) -> Reply {
    if !valid_request(&key) {
        return Err(bad());
    }
    let path = format!("/api/internal/apps/{APP_ID}/installations/{key}");
    let request = app
        .bridge
        .identity(&actor.token, Method::GET, &path, None)
        .await?;
    let status = request["status"]
        .as_str()
        .ok_or_else(providers::unavailable)?;
    Ok(Json(json!({"status":status})))
}
