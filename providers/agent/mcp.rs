//! Run-scoped MCP bridge. Only the provider sees the Core bearer, approvals,
//! and upstream URLs. Codex receives reviewed function definitions and results.
use super::*;
use futures_util::{StreamExt, TryStreamExt, stream};
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const VERSION: &str = "2025-06-18";
const UNAVAILABLE: Problem = Problem(
    StatusCode::BAD_GATEWAY,
    "mcp_unavailable",
    "Не удалось получить подтверждённый каталог MCP.",
);
const UNKNOWN: Problem = Problem(
    StatusCode::BAD_GATEWAY,
    "mcp_outcome_unknown",
    "Результат вызова MCP неизвестен. Проверьте состояние перед повтором.",
);

pub struct Mcp {
    stopped: AtomicBool,
    routes: Vec<Route>,
    tools: BTreeMap<String, Tool>,
}

struct Tool {
    index: usize,
    name: String,
    definition: Value,
    ask: bool,
    core_read_only: bool,
    digest: String,
}

struct Route {
    request: Value,
    initial: Value,
    // Core validates the catalog and policy on every RPC. Only its immutable
    // catalog can share a session. An app endpoint can change independently.
    cached: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    session: Option<Session>,
    // Once a grant drops or changes a reviewed rule, keep it unavailable for
    // this run, even if a later refresh for another tool restores that rule.
    revoked: HashSet<String>,
}

#[derive(Clone)]
struct Session {
    grant: Value,
    session: Option<String>,
}

fn timestamp(grant: &Value) -> Result<i64> {
    OffsetDateTime::parse(string(&grant["expiresAt"])?, &Rfc3339)
        .map(|t| t.unix_timestamp())
        .map_err(|_| DENIED)
}

fn now_seconds() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

// Core McpToolAccess hashes ordinal (UTF-16) keys and binary64 numbers;
// JSON serialization order, decimal spelling and signed zero do not matter.
fn canonical(v: &Value) -> Result<String> {
    Ok(match v {
        Value::Array(values) => format!(
            "[{}]",
            values
                .iter()
                .map(canonical)
                .collect::<Result<Vec<_>>>()?
                .join(",")
        ),
        Value::Object(object) => {
            let mut keys: Vec<_> = object.keys().collect();
            keys.sort_unstable_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            let parts = keys
                .into_iter()
                .map(|key| {
                    Ok(format!(
                        "{}:{}",
                        serde_json::to_string(key)?,
                        canonical(&object[key])?
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            format!("{{{}}}", parts.join(","))
        }
        Value::Number(_) => {
            let n = v.as_f64().filter(|n| n.is_finite()).ok_or(DENIED)?;
            format!("#{:016x}", if n == 0. { 0 } else { n.to_bits() })
        }
        _ => v.to_string(),
    })
}

fn validate(grant: &Value, core: bool) -> Result<()> {
    let url = reqwest::Url::parse(string(&grant["url"])?).map_err(|_| DENIED)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(DENIED);
    }
    string(&grant["token"])?;
    if timestamp(grant)? <= now_seconds() {
        return Err(DENIED);
    }
    if core {
        string(&grant["catalogRevision"])?;
    }
    // Never infer per-tool authorization from a legacy target-wide grant.
    string(&grant["toolRevision"])?;
    let mut seen = HashSet::new();
    for rule in grant["toolRules"].as_array().ok_or(DENIED)? {
        let hash = string(&rule["digest"])?;
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !seen.insert(string(&rule["name"])?)
            || !matches!(rule["mode"].as_str(), Some("run" | "ask"))
        {
            return Err(DENIED);
        }
    }
    Ok(())
}

impl Mcp {
    pub async fn load(app: &App, admission: &str, selection: &Value) -> Result<Self> {
        if selection
            .get("connections")
            .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
        {
            return Err(UNSUPPORTED);
        }
        let targets = match selection.get("targets") {
            Some(targets) => targets.as_array().ok_or(INVALID)?.as_slice(),
            None => &[],
        };
        if targets.len() > 16 {
            return Err(INVALID);
        }
        let mut routes = vec![];
        let mut tools = BTreeMap::new();
        let pending: Vec<_> = targets
            .iter()
            .map(|target| Route::open(app, admission, target))
            .collect();
        let mut catalogs = stream::iter(pending).buffered(4);
        while let Some((route, definitions)) = catalogs.try_next().await? {
            let core = route.core();
            let target = &route.request["target"];
            let label = if core {
                "core"
            } else {
                string(&target["appId"])?
            };
            for rule in array(&route.initial["toolRules"]) {
                let name = string(&rule["name"])?;
                // An in-turn grant cannot be withdrawn from native tools.
                // Only release_all, after the CLI has stopped, may end it.
                if core && name == "release_workspace_lease" {
                    continue;
                }
                if let Some(selected) = route.request["tools"].as_array()
                    && !selected.iter().any(|n| n == name)
                {
                    continue;
                }
                let Some(definition) = definitions.get(name) else {
                    continue;
                };
                let hash = string(&rule["digest"])?;
                if !core && digest(canonical(definition)?) != hash {
                    continue;
                }
                if !definition["inputSchema"].is_object() {
                    continue;
                }
                // Thread/resume retains the original registry. A stale tool
                // must never route to a new installation or changed schema.
                let key = digest(json!([target, name, hash]).to_string());
                let slug: String = name
                    .chars()
                    .take(40)
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let alias = format!("mcp_{}__{slug}", &key[..16]);
                let description = format!(
                    "{} · {}. {}",
                    label,
                    name,
                    definition["description"].as_str().unwrap_or("")
                );
                let tool = Tool {
                    index: routes.len(),
                    name: name.into(),
                    ask: rule["mode"] == "ask",
                    core_read_only: core
                        && definition["annotations"]["readOnlyHint"] == true
                        && definition["annotations"]["destructiveHint"] != true,
                    digest: hash.into(),
                    definition: json!({"type":"function","name":alias,"description":description,
                        "inputSchema":definition["inputSchema"]}),
                };
                if tools.insert(alias, tool).is_some() {
                    return Err(INVALID);
                }
            }
            routes.push(route);
        }
        Ok(Self {
            routes,
            tools,
            stopped: AtomicBool::new(false),
        })
    }

    pub(super) fn acquisition(&self, alias: &str) -> Option<&str> {
        let tool = self.tools.get(alias)?;
        (self.routes[tool.index].core()
            && matches!(
                tool.name.as_str(),
                "prepare_workspace" | "acquire_workspace_lease"
            ))
        .then_some(tool.name.as_str())
    }
    pub(super) fn can_acquire(&self) -> bool {
        self.tools
            .keys()
            .any(|name| self.acquisition(name).is_some())
    }
    pub fn definitions(&self) -> Vec<Value> {
        self.tools.values().map(|t| t.definition.clone()).collect()
    }

    // A grant refresh or approval may outlive the run. Stop new dispatches
    // while still allowing an in-flight write to report its actual outcome.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }

    fn check_running(&self) -> Result<()> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(CONFLICT);
        }
        Ok(())
    }

    pub async fn call(&self, app: &App, name: &str, args: &Value) -> Result<Value> {
        self.check_running()?;
        let tool = self.tools.get(name).ok_or(DENIED)?;
        if !args.is_object() {
            return Err(INVALID);
        }
        let route = &self.routes[tool.index];
        let session = route.current(app, tool, None).await?;
        let result = self.invoke(app, &session, tool, args).await;
        if !matches!(&result, Err(p) if p.1 == "mcp_access_denied") {
            return result;
        }
        // Only Core can attest rejection before dispatch. Retry once using
        // the same admission and arguments, never a previously issued ticket.
        self.check_running()?;
        let fresh = route
            .current(app, tool, Some(&session.grant["token"]))
            .await?;
        self.invoke(app, &fresh, tool, args).await
    }

    async fn invoke(
        &self,
        app: &App,
        session: &Session,
        tool: &Tool,
        args: &Value,
    ) -> Result<Value> {
        self.check_running()?;
        let route = &self.routes[tool.index];
        let original = string(&session.grant["token"])?;
        let args = json!({"name":tool.name,"arguments":args});
        let mut token = original.to_owned();
        if tool.ask {
            let approval = app
                .service(
                    "/agent/mcp/ask",
                    &json!({
                        "token":original,"name":tool.name,"arguments":args["arguments"]
                    }),
                )
                .await;
            if route.core() && matches!(&approval, Err(p) if p.0 == StatusCode::FORBIDDEN) {
                // Refusal and expiry can look identical here. Do not prompt
                // again. The next invocation must check the current grant.
                let mut cache = route.cached.lock().await;
                if cache
                    .session
                    .as_ref()
                    .is_some_and(|s| s.grant["token"] == original)
                {
                    cache.session = None;
                }
            }
            let approval = approval?;
            self.check_running()?;
            token = string(&approval["token"])?.to_owned();
            if token == original {
                return Err(DENIED);
            }
            if !route.core() {
                // App tickets are relay-only. Only Core may redeem them, for
                // exactly the approved arguments. Never retry a lost response.
                let answer = app
                    .service(
                        "/agent/mcp/dispatch",
                        &json!({
                            "token":token,"name":tool.name,"arguments":args["arguments"]
                        }),
                    )
                    .await
                    .map_err(|_| UNKNOWN)?;
                let result = answer
                    .get("result")
                    .filter(|v| v.is_object())
                    .ok_or(UNKNOWN)?;
                if result.to_string().contains(&token) {
                    return Err(UNKNOWN);
                }
                return Ok(result.clone());
            }
        }
        match session.rpc(app, "tools/call", args, &token).await {
            Ok((result, _)) if result.is_object() => Ok(result),
            Err(p) if route.core() && p.0 == StatusCode::FORBIDDEN => Err(p),
            Err(p) if p.1 == "mcp_request_rejected" => Err(p),
            // App-provided annotations are not evidence of no effects. A
            // failed Core read can be reported to the model without replay.
            _ if tool.core_read_only => Err(Problem(
                StatusCode::BAD_GATEWAY,
                "mcp_read_failed",
                "Не удалось получить данные из Core. Повторите запрос на чтение позже.",
            )),
            _ => Err(UNKNOWN),
        }
    }
}

impl Route {
    fn core(&self) -> bool {
        self.request["target"]["kind"] == "core"
    }

    async fn open(
        app: &App,
        admission: &str,
        selection: &Value,
    ) -> Result<(Route, HashMap<String, Value>)> {
        let target = &selection["target"];
        let core = match string(&target["kind"])? {
            "core" => true,
            "app" => {
                for key in ["appId", "installationId", "key"] {
                    string(&target[key])?;
                }
                false
            }
            _ => return Err(INVALID),
        };
        // This provider only supports Core-owned per-tool policy. Never
        // silently ignore stricter caller-supplied policy overrides.
        if !selection["policy"].is_null() {
            return Err(UNSUPPORTED);
        }
        let mut request = json!({"admissionRef":admission,"target":target,"toolPolicyVersion":1});
        if let Some(tools) = selection.get("tools") {
            if tools
                .as_array()
                .is_none_or(|v| v.len() > 1000 || v.iter().any(|t| string(t).is_err()))
            {
                return Err(INVALID);
            }
            request["tools"] = tools.clone();
        }
        let grant = app.service("/agent/mcp/token", &request).await?;
        validate(&grant, core)?;
        let mut cache = None;
        let definitions = if array(&grant["toolRules"]).is_empty() {
            HashMap::new()
        } else {
            let session = Session::open(app, &grant).await?;
            let catalog = session.catalog(app).await?;
            if core {
                cache = Some(session);
            }
            catalog
        };
        Ok((
            Self {
                request,
                initial: grant,
                cached: Mutex::new(Cache {
                    session: cache,
                    ..Cache::default()
                }),
            },
            definitions,
        ))
    }

    async fn current(&self, app: &App, tool: &Tool, rejected: Option<&Value>) -> Result<Session> {
        let mut cache = if self.core() {
            Some(self.cached.lock().await)
        } else {
            None
        };
        if let Some(slot) = cache.as_deref_mut() {
            if slot.revoked.contains(&tool.name) {
                return Err(DENIED);
            }
            // A concurrent caller may already have replaced this bearer.
            if let Some(session) = &slot.session
                && rejected != Some(&session.grant["token"])
                && timestamp(&session.grant)? > now_seconds() + 5
            {
                return Ok(session.clone());
            }
            slot.session = None;
        }
        let grant = app.service("/agent/mcp/token", &self.request).await?;
        validate(&grant, self.core())?;
        if grant["url"] != self.initial["url"]
            || grant["catalogRevision"] != self.initial["catalogRevision"]
            || (!self.core() && grant["toolRevision"] != self.initial["toolRevision"])
            || rejected == Some(&grant["token"])
        {
            return Err(DENIED);
        }
        // Core's toolRevision covers the whole target. A change to another
        // tool must neither interrupt this call nor expand the initial scope.
        let rules: HashMap<_, _> = array(&grant["toolRules"])
            .iter()
            .filter_map(|r| Some((r["name"].as_str()?, r)))
            .collect();
        if let Some(slot) = cache.as_deref_mut() {
            for original in array(&self.initial["toolRules"]) {
                let name = string(&original["name"])?;
                if rules.get(name).is_none_or(|rule| {
                    rule["mode"] != original["mode"] || rule["digest"] != original["digest"]
                }) {
                    slot.revoked.insert(name.to_owned());
                }
            }
        }
        if !rules
            .get(tool.name.as_str())
            .is_some_and(|r| r["digest"] == tool.digest && (r["mode"] == "ask") == tool.ask)
        {
            return Err(DENIED);
        }
        let session = Session::open(app, &grant).await?;
        if let Some(slot) = cache.as_deref_mut() {
            slot.session = Some(session.clone());
        } else {
            let catalog = session.catalog(app).await?;
            let definition = catalog.get(&tool.name).ok_or(DENIED)?;
            if digest(canonical(definition)?) != tool.digest {
                return Err(DENIED);
            }
        }
        Ok(session)
    }
}

impl Session {
    async fn open(app: &App, grant: &Value) -> Result<Self> {
        let mut session = Self {
            grant: grant.clone(),
            session: None,
        };
        let token = string(&grant["token"])?;
        let (init, id) = session
            .rpc(
                app,
                "initialize",
                json!({
                    "protocolVersion":VERSION,"capabilities":{},
                    "clientInfo":{"name":env!("CARGO_PKG_NAME"),"version":env!("CARGO_PKG_VERSION")}
                }),
                token,
            )
            .await?;
        if !init.is_object() {
            return Err(UNAVAILABLE);
        }
        session.session = id;
        session
            .rpc(app, "notifications/initialized", json!({}), token)
            .await?;
        Ok(session)
    }

    async fn catalog(&self, app: &App) -> Result<HashMap<String, Value>> {
        let token = string(&self.grant["token"])?;
        let mut entries = HashMap::new();
        let mut cursors = HashSet::new();
        let mut params = json!({});
        let mut budget = 16 * 1024 * 1024_usize;
        for _ in 0..20 {
            let (page, _) = self.rpc(app, "tools/list", params, token).await?;
            for tool in page["tools"].as_array().ok_or(UNAVAILABLE)? {
                budget = budget
                    .checked_sub(tool.to_string().len())
                    .ok_or(UNAVAILABLE)?;
                let name = string(&tool["name"])?;
                if name.len() > 1024 || entries.insert(name.to_owned(), tool.clone()).is_some() {
                    return Err(UNAVAILABLE);
                }
            }
            let Some(cursor) = page["nextCursor"].as_str().filter(|v| !v.is_empty()) else {
                return Ok(entries);
            };
            if !cursors.insert(cursor.to_owned()) {
                return Err(UNAVAILABLE);
            }
            params = json!({"cursor":cursor});
        }
        Err(UNAVAILABLE)
    }

    async fn rpc(
        &self,
        app: &App,
        method: &str,
        params: Value,
        token: &str,
    ) -> Result<(Value, Option<String>)> {
        let notification = method == "notifications/initialized";
        let call_id = id();
        let mut body = json!({"jsonrpc":"2.0","method":method,"params":params});
        if !notification {
            body["id"] = json!(call_id)
        }
        let mut request = app
            .http
            .post(string(&self.grant["url"])?)
            .timeout(Duration::from_secs(if method == "tools/call" {
                120
            } else {
                10
            }))
            .bearer_auth(token)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", VERSION);
        if let Some(session) = &self.session {
            request = request.header("mcp-session-id", session)
        }
        let mut response = request.json(&body).send().await?;
        if method == "tools/call" && response.status() == StatusCode::FORBIDDEN {
            return Err(forbidden(response).await);
        }
        if !response.status().is_success() {
            if method == "tools/call" {
                return Err(UNAVAILABLE);
            }
            return Err(Problem(
                response.status(),
                "mcp_discovery_rejected",
                UNAVAILABLE.2,
            ));
        }
        if notification {
            return Ok((Value::Null, None));
        }
        let session = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let sse = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.starts_with("text/event-stream"));
        let mut bytes = Vec::new();
        let mut offset = 0;
        while let Some(chunk) = response.chunk().await? {
            if bytes.len() + chunk.len() > 16 * 1024 * 1024 {
                return Err(UNAVAILABLE);
            }
            bytes.extend_from_slice(&chunk);
            if sse {
                // A stream can remain open after sending the response. Ignore
                // progress and other notifications, including their IDs.
                while let Some(i) = bytes[offset..].iter().position(|&b| b == b'\n') {
                    let line = &bytes[offset..offset + i];
                    offset += i + 1;
                    if let Some(data) = line.strip_prefix(b"data:")
                        && let Ok(value) = serde_json::from_slice::<Value>(data)
                        && value["id"] == call_id
                    {
                        return Ok((checked(value, &call_id, token)?, session));
                    }
                }
            }
        }
        let value = serde_json::from_slice(&bytes).map_err(|_| UNAVAILABLE)?;
        Ok((checked(value, &call_id, token)?, session))
    }
}

// Core's endpoint filter returns this specific code before invoking a
// tool. Do not retry other refusals, including a rejected approval.
async fn forbidden(mut response: reqwest::Response) -> Problem {
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if bytes.len() + chunk.len() <= 4096 => bytes.extend_from_slice(&chunk),
            Ok(None) => break,
            _ => return DENIED,
        }
    }
    if serde_json::from_slice::<Value>(&bytes).is_ok_and(|v| v["code"] == "mcp_access_denied") {
        return Problem(
            StatusCode::FORBIDDEN,
            "mcp_access_denied",
            "Core отклонил запрос до выполнения. Проверьте доступ к инструменту.",
        );
    }
    DENIED
}

fn checked(mut value: Value, call_id: &str, token: &str) -> Result<Value> {
    // Invalid request, method or parameters are explicit protocol refusals.
    // An internal error could occur after a write. Never expose raw errors.
    if value["id"] == call_id
        && value["jsonrpc"] == "2.0"
        && value.get("result").is_none()
        && value["error"]["message"].is_string()
        && matches!(value["error"]["code"].as_i64(), Some(-32602..=-32600))
    {
        return Err(Problem(
            StatusCode::BAD_REQUEST,
            "mcp_request_rejected",
            "Сервер MCP отклонил запрос. Проверьте название инструмента и параметры.",
        ));
    }
    if value["id"] != call_id
        || !value["error"].is_null()
        || value["result"].is_null()
        || value["result"].to_string().contains(token)
    {
        return Err(UNAVAILABLE);
    }
    Ok(value["result"].take())
}

#[cfg(test)]
mod refresh_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Path, routing::post};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[test]
    fn canonical_digest_matches_core_across_number_spellings() {
        let cases = [
            (
                "[1.0,-0,1e-3,1e-7,1e21,5e-324,1.7976931348623157e308,-12.5]",
                "81e0d15676f73b6ad0620c9e9c6f0d9124d4b056ff67fd8f2998418f475b5153",
            ),
            (
                "[1e0,0.000001,1e20,-1e+23,9007199254740992]",
                "caa053336e6915e82c23ea5f370430159cfa26bf083b095f429b8f70a38368fe",
            ),
        ];
        for (values, hash) in cases {
            let input: Value = serde_json::from_str(values).unwrap();
            let tool = json!({"name":"write","inputSchema":{"type":"object","enum":input}});
            assert_eq!(digest(canonical(&tool).unwrap()), hash);
        }
        assert_eq!(
            canonical(&json!({"Ａ":"a","𐌀":"b"})).unwrap(),
            r#"{"𐌀":"b","Ａ":"a"}"#
        );
    }

    #[derive(Default)]
    struct Mock {
        url: String,
        changed: AtomicBool,
        token: AtomicUsize,
        ask: AtomicUsize,
        dispatch: AtomicUsize,
        invoke: AtomicUsize,
    }

    fn definition(changed: bool) -> Value {
        let mut tool = json!({"name":"write","inputSchema":{"type":"object"}});
        if changed {
            tool["description"] = json!("replaced");
        }
        tool
    }

    async fn authority(
        State(m): State<Arc<Mock>>,
        Path(op): Path<String>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        assert_eq!(headers["authorization"], "Bearer service");
        Json(match op.as_str() {
            "token" => {
                assert_eq!(body["admissionRef"], "run");
                assert_eq!(body["toolPolicyVersion"], 1);
                m.token.fetch_add(1, Ordering::SeqCst);
                let mut grant = json!({"url":format!("{}/mcp",m.url),"token":"provider-only",
                    "expiresAt":"2099-01-01T00:00:00Z","toolRevision":"rules",
                    "toolRules":[{"name":"write","mode":"ask","digest":digest(canonical(&definition(false)).unwrap())}]});
                if body["target"]["kind"] == "core" {
                    grant["catalogRevision"] = json!("cat");
                    for name in [
                        "prepare_workspace",
                        "acquire_workspace_lease",
                        "release_workspace_lease",
                    ] {
                        grant["toolRules"].as_array_mut().unwrap().push(json!({
                            "name":name,"mode":"run","digest":digest(name)
                        }));
                    }
                }
                grant
            }
            "ask" => {
                m.ask.fetch_add(1, Ordering::SeqCst);
                assert_eq!(
                    body,
                    json!({"name":"write","arguments":{"value":1},"token":"provider-only"})
                );
                json!({"token":"single-use"})
            }
            "dispatch" => {
                m.dispatch.fetch_add(1, Ordering::SeqCst);
                assert_eq!(
                    body,
                    json!({"name":"write","arguments":{"value":1},"token":"single-use"})
                );
                json!({"result":{"content":[]}})
            }
            _ => panic!(),
        })
    }

    async fn upstream(
        State(m): State<Arc<Mock>>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Response {
        let method = body["method"].as_str().unwrap();
        assert_eq!(
            headers["authorization"],
            if method == "tools/call" {
                "Bearer single-use"
            } else {
                "Bearer provider-only"
            }
        );
        if method != "initialize" {
            assert_eq!(headers["mcp-session-id"], "bound");
        }
        let result = match method {
            "initialize" => json!({"protocolVersion":VERSION}),
            "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
            "tools/list" => {
                json!({"tools":[definition(m.changed.load(Ordering::SeqCst)),{"name":"disabled","inputSchema":{"type":"object"}},
                    {"name":"prepare_workspace","inputSchema":{"type":"object"}},
                    {"name":"acquire_workspace_lease","inputSchema":{"type":"object"}},
                    {"name":"release_workspace_lease","inputSchema":{"type":"object"}}]})
            }
            "tools/call" => {
                let previous = m.invoke.fetch_add(1, Ordering::SeqCst);
                assert_eq!(
                    body["params"],
                    json!({"name":"write","arguments":{"value":1}})
                );
                if previous == 2 {
                    return StatusCode::BAD_GATEWAY.into_response();
                }
                json!({"content":[]})
            }
            _ => panic!(),
        };
        let response = json!({"jsonrpc":"2.0","id":body["id"],"result":result});
        if method == "tools/list" {
            return (
                [("content-type", "text/event-stream")],
                format!(": keepalive\n\ndata: {response}\n\n"),
            )
                .into_response();
        }
        ([("mcp-session-id", "bound")], Json(response)).into_response()
    }

    #[tokio::test]
    async fn core_reuses_authority_and_app_dispatch_requires_exact_reviewed_definition() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let m = Arc::new(Mock {
            url: format!("http://{}", listener.local_addr().unwrap()),
            ..Mock::default()
        });
        let router = Router::new()
            .route(
                &format!("/api/internal/apps/{}/agent/mcp/{{op}}", crate::APP_ID),
                post(authority),
            )
            .route("/mcp", post(upstream))
            .with_state(m.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let app = crate::test_app(dir.path(), &m.url).await;
        let selection = json!({"targets":[{"target":{"kind":"core"},"tools":["write","prepare_workspace","acquire_workspace_lease","release_workspace_lease"]}]});
        let core = Mcp::load(&app, "run", &selection).await.unwrap();
        assert_eq!(core.definitions().len(), 3);
        assert!(core.can_acquire());
        assert_eq!(
            core.tools
                .keys()
                .filter(|a| core.acquisition(a).is_some())
                .count(),
            2
        );
        assert!(
            !core
                .tools
                .values()
                .any(|tool| tool.name == "release_workspace_lease")
        );
        let definition = core
            .definitions()
            .into_iter()
            .find(|t| t["name"].as_str().unwrap().ends_with("__write"))
            .unwrap();
        assert!(!definition.to_string().contains("provider-only"));
        let name = definition["name"].as_str().unwrap();
        let args = json!({"value":1});
        core.call(&app, name, &args).await.unwrap();
        core.call(&app, name, &args).await.unwrap();
        assert_eq!(m.token.load(Ordering::SeqCst), 1);
        assert_eq!(m.invoke.load(Ordering::SeqCst), 2);
        let selection = json!({"targets":[{"target":{"kind":"app","appId":"test","installationId":"a","key":"default"},"tools":["write"]}]});
        let routed = Mcp::load(&app, "run", &selection).await.unwrap();
        let selected = routed.definitions().pop().unwrap();
        let alias = selected["name"].as_str().unwrap();
        assert_ne!(name, alias);
        assert!(routed.call(&app, name, &args).await.is_err());
        routed.call(&app, alias, &args).await.unwrap();
        m.changed.store(true, Ordering::SeqCst);
        assert!(routed.call(&app, alias, &args).await.is_err());
        assert_eq!(m.ask.load(Ordering::SeqCst), 3);
        assert_eq!(m.dispatch.load(Ordering::SeqCst), 1);
        assert_eq!(m.invoke.load(Ordering::SeqCst), 2);
        m.changed.store(false, Ordering::SeqCst);
        let lost = core.call(&app, name, &args).await;
        let response = bridge::Bridge::response(lost, false);
        assert!(response.uncertain);
        assert_eq!(response.result["success"], false);
        assert_eq!(m.invoke.load(Ordering::SeqCst), 3);
    }
}
