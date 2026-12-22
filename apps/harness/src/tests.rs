use super::*;
use axum::{
    body::{Body, Bytes, to_bytes},
    extract::{Path as Param, State},
    http::{HeaderMap, Request, Uri},
    middleware::{Next, from_fn},
    routing::put,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt;
mod area_tests;
mod decision_tests;
mod diagnostic_storage_tests;
mod diagnostics_tests;
mod external_boundary;
mod external_tests;
mod input_tests;
mod link_tests;
mod live_tests;
mod output_tests;
mod platform_tests;
mod profile_tests;
mod recovery_tests;
mod retry_tests;
mod settings_tests;
mod sidebar_tests;
use platform_tests::{context_text, platform_routes};
mod steering_tests;
mod stream_tests;
mod timeline_tests;
mod tool_tests;
mod usage_tests;

// Only Core and the provider are doubles. The Harness router, SDK, worker and
// file-backed SQLite store exercise the same paths as a running installation.
async fn serve_local(routes: Router) -> String {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    // Each test owns a separate Tokio runtime, including its loopback servers.
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    base
}

fn provider_ref() -> Value {
    json!({"appId":"fixture.agent","installationId":"installation-1","key":"default"})
}

fn core_routes(provider: String) -> Router {
    counted_core_routes(provider, Default::default())
}

fn counted_core_routes(provider: String, checks: Arc<AtomicUsize>) -> Router {
    let mut descriptor = provider_ref();
    descriptor["version"] = json!(2);
    descriptor["available"] = json!(true);
    descriptor["displayName"] = json!("Loopback");
    Router::new().merge(platform_routes())
        .route("/api/internal/apps/haas.harness/ui/bootstrap",get(async |headers:HeaderMap| {
            assert!(headers.contains_key("x-hosty-user-token"));
            Json(json!({"version":1,"userId":"alice","coreOrigin":"http://core.test",
                "app":{"appId":"haas.harness","installationId":"harness"},
                "peer":{"appId":"shell","installationId":"current","origins":["https://shell.test"]}}))
        }))
        .route(
            "/api/auth/apps/token",
            post(async |Json(body): Json<Value>| {
                assert_eq!(body["code"], "fixture-code");
                assert_eq!(body["codeVerifier"], "v".repeat(43));
                Json(json!({"accessToken":"owner","expiresInSeconds":3600,"tokenType":"Bearer"}))
            }),
        )
        .route(
            "/api/auth/apps/revalidate",
            post(async move |Json(body): Json<Value>| {
                checks.fetch_add(1, Ordering::Relaxed);
                let (user, role) = match body["accessToken"].as_str() {
                    Some("owner") => ("alice", "host.admin"),
                    Some("other") => ("bob", "host.admin"),
                    Some("member") => ("charlie", "host.user"),
                    _ => return Json(json!({"active":false})),
                };
                Json(json!({"active":true,"appId":APP_ID,"userId":user,"hostRole":role}))
            }),
        )
        .route(
            "/api/internal/apps/haas.harness/providers/agent",
            get(async move |headers: HeaderMap, uri: Uri| {
                assert!(matches!(headers["x-hosty-user-token"].to_str().unwrap(), "owner" | "hosty_provider.2.fixture" | external_tests::START_TOKEN));
                assert_eq!(uri.query(), Some("named=true"));
                Json(json!({"providers":[descriptor]}))
            }),
        )
        .route(
            "/api/internal/apps/haas.harness/agent/authorize",
            post(async move |headers: HeaderMap, Json(body): Json<Value>| {
                if headers["x-hosty-user-token"] == external_tests::START_TOKEN {
                    assert!(matches!(body["operation"].as_str(), Some("connections.list" | "connections.models")));
                } else {
                    assert!(matches!(headers["x-hosty-user-token"].to_str().unwrap(), "owner" | "hosty_provider.2.fixture"));
                }
                if headers["x-hosty-user-token"]=="hosty_provider.2.fixture" && body["operation"]=="runs.start" {
                    assert_eq!(body["sessionId"], external_tests::OPENING);
                    assert_eq!(body["conversation"]["sessionId"], body["sessionId"]);
                    assert_eq!(body["path"],format!("/sessions/{}/runs/{}",external_tests::OPENING,body["runId"].as_str().unwrap()));
                    assert!(body["ceiling"]["mcp"].is_null());
                    assert!(body["ceiling"]["workflow"].is_null());
                }else{assert_eq!(body["provider"], provider_ref());}
                Json(
                    json!({"provider":provider_ref(),"baseUrl":provider,"token":"operation","admissionRef":"opening",
                        "expiresAt":"2099-01-01T00:00:00Z"}),
                )
            }),
        )
        .route("/api/internal/apps/haas.harness/app-directory",get(async |headers:HeaderMap| {
            assert!(!headers.contains_key("x-hosty-user-token"));
            Json(json!({"apps":[{"id":"shell"}]}))
        }))
        .route("/api/internal/apps/haas.harness/provider/introspect",post(async |headers:HeaderMap,Json(body):Json<Value>| {
            assert!(!headers.contains_key("x-hosty-user-token"));
            assert_eq!(body["kind"],"assistant");
            assert_eq!(body["key"],"default");
            let (user,role,installation)=match body["token"].as_str(){
                Some("shell")=>("alice","host.admin","current"),
                Some("new-shell")=>("alice","host.admin","replacement"),
                Some("shell-bob")=>("bob","host.admin","current"),
                Some("shell-user")=>("guest","host.user","current"),
                _=>return StatusCode::UNAUTHORIZED.into_response()
            };
            Json(json!({"kind":"assistant","key":"default","callerAppId":"shell","callerInstallation":installation,"userId":user,"hostRole":role})).into_response()
        }))
        .layer(from_fn(async |req: Request<Body>, next: Next| {
            assert_eq!(req.headers()[header::AUTHORIZATION], "Bearer service");
            next.run(req).await
        }))
        .route(
            "/api/auth/apps/protocol",
            get(async || Json(json!({"version":2}))),
        )
}

#[derive(Default)]
enum Scenario {
    #[default]
    Complete,
    KeepRunning,
    RejectStart,
    Unsent,
    AutomaticStop,
    ReadDenied,
    Busy,
    LoseReplies,
    MissingAdmission,
    Diagnostics,
    PrepareWorkspace,
    Output,
}

#[derive(Default)]
struct AgentLog {
    session: Value,
    sessions: Vec<String>,
    turns: Vec<(String, Value)>,
    scenario: Scenario,
    stops: Vec<Bytes>,
    stop_polls: usize,
    downloads: usize,
    receipts: usize,
    decision: Option<decision_tests::Question>,
    stream: Option<stream_tests::Feed>,
    live: Option<steering_tests::Agent>,
}
type SharedLog = Arc<Mutex<AgentLog>>;

async fn create_session(
    State(log): State<SharedLog>,
    Param(session): Param<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let mut log = log.lock().await;
    log.sessions.push(session.clone());
    assert_eq!(
        body["configuration"]["connection"],
        json!({"id":"local","revision":"1"})
    );
    log.session = json!({
        "ref":{"id":session,"provider":provider_ref()},"configuration":body["configuration"],
        "revision":"1","configurationRevision":"1","nativeState":"not_created",
        "configurationDigest":providers::fingerprint(&body["configuration"]),
        "activeRun":null,"resolvedSkills":[]
    });
    Json(log.session.clone())
}

fn snapshot(session: &str, run: &str, state: &str) -> Json<Value> {
    let complete = matches!(state, "succeeded" | "cancelled");
    let revision = if complete { "2" } else { "1" };
    let mut data = json!({
        "ref":{"provider":provider_ref(),"id":run},"sessionId":session,
        "revision":revision,"configurationRevision":"1","generation":run,
        "lastSequence":revision,"cursor":revision,
        "state":state,"phase":if complete {"terminal"} else {"executing"},
        "stopConfirmed":complete,"writerScopeClosed":complete,"freshness":"current",
        "observedAt":now(),"pending":[],"messages":[],"tools":[],
        "effects":{"certainty":"known","unresolvedCallIds":[]}
    });
    if state == "cancelled" {
        data["result"] = json!({"status":"cancelled"});
    } else if complete {
        let reply = format!("Answer to {run}");
        data["result"] = json!({"status":"succeeded","text":reply,"messageId":run});
        data["messages"] = json!([{"id":run,"role":"assistant","text":reply,"state":"complete"}]);
    }
    Json(data)
}

async fn start_run(
    State(log): State<SharedLog>,
    Param((session, run)): Param<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    let mut log = log.lock().await;
    assert_eq!(log.session["ref"]["id"], session);
    assert_eq!(body["expectedSessionRevision"], log.session["revision"]);
    assert_eq!(
        body["configurationRevision"],
        log.session["configurationRevision"]
    );
    log.turns.push((run.clone(), body));
    if let Some(data) = steering_tests::observe(&log, &run) {
        return data.into_response();
    }
    if log.stream.is_some() {
        let mut started = snapshot(&session, &run, "queued");
        started.0["phase"] = json!("preparing");
        return started.into_response();
    }
    match log.scenario {
        Scenario::Busy => (
            StatusCode::CONFLICT,
            Json(json!({"error":{"code":"provider_busy","retryable":true}})),
        )
            .into_response(),
        Scenario::Unsent => retry_tests::unsent(&session, &run).into_response(),
        Scenario::AutomaticStop => {
            let mut s = snapshot(&session, &run, "cancelled");
            s.0["messages"] = json!([{"id":"answer","role":"assistant","text":"Checking changes"}]);
            s.0["result"]["error"] = json!({"code":"agent_authorization_unavailable",
                "retryable":false,"message":"private details"});
            s.into_response()
        }
        Scenario::RejectStart => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error":{"code":"invalid_input","retryable":false}})),
        )
            .into_response(),
        // The provider received the request, but the client gets no snapshot.
        Scenario::LoseReplies => StatusCode::ACCEPTED.into_response(),
        Scenario::Output => output_tests::image(&session, &run, false).into_response(),
        _ => snapshot(&session, &run, "running").into_response(),
    }
}

async fn stop_run(
    State(log): State<SharedLog>,
    Param(run): Param<String>,
    bytes: Bytes,
) -> Response {
    let mut log = log.lock().await;
    assert_eq!(log.turns.last().unwrap().0, run);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    log.stops.push(bytes);
    if log.stops.len() == 1 && log.stream.is_none() {
        // Missing acknowledgement after the provider recorded the cancellation.
        return StatusCode::ACCEPTED.into_response();
    }
    Json(
        json!({"requestId":body["requestId"],"state":"accepted","revision":"1",
        "run":{"provider":provider_ref(),"id":run}}),
    )
    .into_response()
}

async fn read_run(State(log): State<SharedLog>, Param(run): Param<String>) -> Response {
    let mut log = log.lock().await;
    if let Some(data) = steering_tests::observe(&log, &run) {
        return data.into_response();
    }
    if let Some(data) = stream_tests::read(&mut log, &run) {
        return data.into_response();
    }
    if let Some(data) = decision_tests::observe(&mut log, &run) {
        return data.into_response();
    }
    assert_eq!(log.turns.last().unwrap().0, run);
    let phase = match log.scenario {
        Scenario::KeepRunning => "running",
        Scenario::ReadDenied => {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"error":{"code":"agent_access_denied","message":"private reason"}})),
            )
                .into_response();
        }
        Scenario::LoseReplies if log.stops.is_empty() => "running",
        Scenario::MissingAdmission if log.stops.is_empty() => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"error":{"code":"run_not_found"}})),
            )
                .into_response();
        }
        Scenario::LoseReplies | Scenario::MissingAdmission => {
            log.stop_polls += 1;
            if log.stop_polls == 1 {
                "running"
            } else {
                "cancelled"
            }
        }
        _ => "succeeded",
    };
    if phase == "running" {
        return snapshot(log.session["ref"]["id"].as_str().unwrap(), &run, phase).into_response();
    }
    log.session["nativeState"] = json!("available");
    log.session["revision"] = json!((log.turns.len() + 1).to_string());
    if matches!(log.scenario, Scenario::Output) {
        return output_tests::image(log.session["ref"]["id"].as_str().unwrap(), &run, true)
            .into_response();
    }
    if matches!(log.scenario, Scenario::Diagnostics) {
        let mut data = snapshot(log.session["ref"]["id"].as_str().unwrap(), &run, phase);
        data.0["tools"] = diagnostic_storage_tests::provider_tools();
        return data.into_response();
    }
    if matches!(log.scenario, Scenario::PrepareWorkspace) {
        let mut data = snapshot(log.session["ref"]["id"].as_str().unwrap(), &run, phase);
        data.0["tools"] = json!([{"id":"preparation","name":"mcp_abc__prepare_workspace",
            "state":"completed","source":{"agentId":"self"}}]);
        return data.into_response();
    }
    snapshot(log.session["ref"]["id"].as_str().unwrap(), &run, phase).into_response()
}

fn agent_routes(log: SharedLog) -> Router {
    Router::new()
        .route("/capabilities", get(async || Json(json!({
            "version":2,"capabilities":["session.resume","skills.catalog"],"eventVersions":["agent-event.1"],
            "configuration":{"resumeCompatible":[]},
            "limits":{"maxCommandBytes":1048576,"maxEventBytes":65536,
                "maxSnapshotBytes":1048576,"maxReplayBytes":1048576,
                "replayRetentionMs":60000,"maxControls":16,"maxPageSize":100}
        }))))
        .route("/connections", get(async || Json(json!({"connections":[
            {"id":"local","revision":"1","name":"Local","ready":true}
        ],"nextCursor":null}))))
        .route("/connections/local/models", get(async || Json(json!({
            "defaultModel":"model", "revision":"1", "models":[
                {"id":"model","reasoningEfforts":["low","high"],"defaultReasoningEffort":"low"},
                {"id":"reviewer","reasoningEfforts":["high"],"defaultReasoningEffort":"high"}
            ]
        }))))
        .route("/sessions/{id}", put(create_session).get(async |State(log): State<SharedLog>, Param(id): Param<String>| {
            let log = log.lock().await;
            assert_eq!(log.session["ref"]["id"], id);
            Json(log.session.clone())
        }))
        .route("/attachments/{file}/chunks/{index}", put(retry_tests::upload))
        .route("/sessions/{id}/runs/{run}", put(start_run))
        .route("/runs/{id}", get(read_run))
        .route("/runs/{id}/responses", post(decision_tests::respond))
        .route("/runs/{id}/controls", post(steering_tests::control))
        .route("/runs/{id}/events", get(recovery_tests::events))
        .route("/runs/{id}/outputs/{key}", get(output_tests::download))
        .route("/runs/{id}/outputs/{key}/ack", put(output_tests::receipt))
        .route("/runs/{id}/stop", put(stop_run))
        .layer(from_fn(async |req: Request<Body>, next: Next| {
            assert_eq!(req.headers()[header::AUTHORIZATION], "Bearer operation");
            assert!(!req.headers().contains_key("x-hosty-user-token"));
            next.run(req).await
        }))
        .with_state(log)
}

struct Fixture {
    api: Router,
    app: App,
    log: SharedLog,
    checks: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        Self::with_routes(Router::new()).await
    }

    async fn with_routes(extra: Router) -> Self {
        let log = SharedLog::default();
        let provider = serve_local(agent_routes(log.clone())).await;
        let checks = Arc::<AtomicUsize>::default();
        let public = serve_local(counted_core_routes(provider, checks.clone()).merge(extra)).await;
        let dir = tempfile::tempdir().unwrap();
        let sidebar = Arc::new(sidebar::Hub::default());
        let app = App {
            output_dir: dir.path().to_owned(),
            core: Arc::new(hosty_app::Client::new(&public, APP_ID, "service").unwrap()),
            bridge: bridge::Bridge::new(&public, "service").unwrap(),
            views: Default::default(),
            db: sidebar
                .connect(&dir.path().join("test.sqlite3"))
                .await
                .unwrap(),
            sidebar,
            public,
            credentials: Default::default(),
            launches: Default::default(),
            feeds: Default::default(),
            wake: Default::default(),
        };
        let api = router(app.clone(), dir.path().join("dist"));
        Self {
            api,
            app,
            log,
            checks,
            _dir: dir,
        }
    }

    async fn send(&self, request: Request<Body>, expected: StatusCode) -> Value {
        let response = self.api.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(status, expected, "unexpected response: {bytes:?}");
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn get(&self, path: &str, actor: &str, expected: StatusCode) -> Value {
        let mut req = Request::get(path);
        if !actor.is_empty() {
            req = req.header(header::AUTHORIZATION, format!("Bearer {actor}"));
        }
        self.send(req.body(Body::empty()).unwrap(), expected).await
    }

    async fn post(&self, path: &str, actor: &str, body: &Value, expected: StatusCode) -> Value {
        let req = Request::post(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {actor}"))
            .header("X-Harness-Request", "1");
        self.send(req.body(Body::from(body.to_string())).unwrap(), expected)
            .await
    }

    async fn one_slot(&self) {
        let req = Request::put("/api/settings")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, "Bearer owner")
            .header("X-Harness-Request", "1")
            .body(Body::from(
                json!({"maxRuns":1,"instructions":""}).to_string(),
            ))
            .unwrap();
        self.send(req, StatusCode::OK).await;
    }

    async fn new_chat(&self, text: &str) -> String {
        let catalog = self.get("/api/connections", "owner", StatusCode::OK).await;
        let request = json!({
            "requestId":id(),"connectionId":catalog["connections"][0]["id"],
            "model":"model","effort":"high","text":text
        });
        let created = self
            .post("/api/chats", "owner", &request, StatusCode::OK)
            .await;
        format!("/api/chats/{}", created["id"].as_str().unwrap())
    }

    async fn wait_for(&self, path: &str, done: impl Fn(&Value) -> bool) -> Value {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let chat = self.get(path, "owner", StatusCode::OK).await;
                if done(&chat) {
                    return chat;
                }
                self.app.wake.notify_one();
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("chat did not reach expected state")
    }

    async fn finished(&self, path: &str, turns: usize) -> Value {
        self.wait_for(path, |chat| {
            assert_ne!(chat["chat"]["status"], "error", "{chat}");
            chat["chat"]["status"] == "idle"
                && chat["messages"].as_array().unwrap().len() >= turns * 2
        })
        .await["messages"]
            .clone()
    }

    async fn shutdown(self, worker: tokio::task::JoinHandle<()>) {
        worker.abort();
        let _ = worker.await;
        self.app.db.close().await;
    }
}

#[tokio::test]
async fn panel_requires_the_same_user_and_an_exact_host() {
    let f = Fixture::new().await;
    let path = "/api/ui/bootstrap?parentOrigin=https%3A%2F%2Fshell.test";
    f.get(path, "", StatusCode::UNAUTHORIZED).await;
    f.get(path, "other", StatusCode::FORBIDDEN).await;
    f.get(
        "/api/ui/bootstrap?parentOrigin=https%3A%2F%2Fother.test",
        "owner",
        StatusCode::FORBIDDEN,
    )
    .await;
    let data = f.get(path, "owner", StatusCode::OK).await;
    assert_eq!(data["userId"], "alice");
    assert_eq!(data["peer"]["appId"], "shell");
}

#[tokio::test]
async fn shell_handoff_is_private_and_requires_manual_submit() {
    let f = Fixture::new().await;
    let route = "/api/assistant/v1/handoffs";
    let ms = time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000;
    let request = Uuid::from_u128(((ms as u128) << 80) | (7 << 76) | (2 << 62));
    let draft = json!({"requestId":request, "prompt":"Check settings", "appIds":["shell"]});
    f.post(route, "owner", &draft, StatusCode::UNAUTHORIZED)
        .await;
    f.post(route, "shell-user", &draft, StatusCode::FORBIDDEN)
        .await;
    f.post(
        route,
        "shell",
        &json!({"requestId":request,"prompt":"Check","appIds":["removed"]}),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let received = f.post(route, "shell", &draft, StatusCode::CREATED).await;
    assert_eq!(
        received,
        f.post(route, "shell", &draft, StatusCode::OK).await
    );
    let key = received["handoffId"].as_str().unwrap();
    let handoff = format!("{route}/{key}");
    let finalize = format!("{handoff}/finalize");
    let body = json!({"attachmentIds":[]});
    for token in ["new-shell", "shell-bob"] {
        f.get(&handoff, token, StatusCode::NOT_FOUND).await;
        f.post(&finalize, token, &body, StatusCode::NOT_FOUND).await;
    }
    let chat = format!("/api/chats/{key}");
    f.get(&chat, "owner", StatusCode::NOT_FOUND).await;
    let result = f.post(&finalize, "shell", &body, StatusCode::OK).await;
    assert_eq!(result["result"]["disposition"], "draft");
    assert_eq!(
        result["result"]["open"]["path"],
        format!("/assistant?chat={key}")
    );
    assert_eq!(
        result,
        f.post(&finalize, "shell", &body, StatusCode::OK).await
    );
    f.get(&chat, "other", StatusCode::NOT_FOUND).await;
    let messages = format!("{chat}/messages");
    f.post(
        &messages,
        "owner",
        &json!({"text":"No target","requestId":id()}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let snapshot = f.get(&chat, "owner", StatusCode::OK).await;
    assert_eq!(
        snapshot["draft"],
        json!({"prompt":"Check settings","appIds":["shell"]})
    );
    assert_eq!(snapshot["queue"], json!([]));
    assert_eq!(snapshot["messages"], json!([]));
    let catalog = f.get("/api/connections", "owner", StatusCode::OK).await;
    let submit = json!({"requestId":id(),"connectionId":catalog["connections"][0]["id"],"model":"model","effort":"high","text":"Edited"});
    f.post(&messages, "owner", &submit, StatusCode::OK).await;
    f.post(&messages, "owner", &submit, StatusCode::OK).await;
    f.post(&finalize, "shell", &body, StatusCode::OK).await;
    let sent = f.get(&chat, "owner", StatusCode::OK).await;
    assert!(sent.get("draft").is_none());
    assert_eq!(sent["chat"]["model"], "model");
    assert_eq!(sent["queue"].as_array().unwrap().len(), 1);
    assert_eq!(sent["queue"][0]["text"], "Edited");
}

#[tokio::test]
async fn requires_a_current_administrator_and_protects_cookie_requests() {
    let f = Fixture::new().await;
    assert_eq!(
        f.get("/api/config", "", StatusCode::OK).await["protocol"],
        2
    );
    f.get("/api/chats", "", StatusCode::UNAUTHORIZED).await;
    f.get("/api/connections", "expired", StatusCode::UNAUTHORIZED)
        .await;
    f.get("/api/chats", "member", StatusCode::FORBIDDEN).await;

    let login = json!({"code":"fixture-code","codeVerifier":"v".repeat(43)});
    let req = Request::post("/api/auth/exchange")
        .header(header::CONTENT_TYPE, "application/json")
        .header("X-Harness-Request", "1")
        .body(Body::from(login.to_string()))
        .unwrap();
    let response = f.api.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let set = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(set.contains("HttpOnly"));
    let cookie = set.split(';').next().unwrap();
    let req = Request::get("/api/auth/me")
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap();
    assert_eq!(f.send(req, StatusCode::OK).await["userId"], "alice");
    let req = Request::get("/api/auth/me")
        .header(header::COOKIE, cookie)
        .header(header::AUTHORIZATION, "Bearer other")
        .body(Body::empty())
        .unwrap();
    assert_eq!(f.send(req, StatusCode::OK).await["userId"], "bob");
    let req = Request::post("/api/chats")
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    f.send(req, StatusCode::FORBIDDEN).await;
    f.app.db.close().await;
}

#[tokio::test]
async fn chat_retries_are_idempotent_and_a_second_turn_resumes_the_same_session() {
    let f = Fixture::new().await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let catalog = f.get("/api/connections", "owner", StatusCode::OK).await;
    let connection = &catalog["connections"][0];
    assert_eq!(connection["provider"], "Loopback");
    assert_eq!(connection["ready"], true);
    assert_eq!(connection["models"][0]["efforts"], json!(["low", "high"]));
    let first = json!({
        "requestId":id(),"connectionId":connection["id"],"model":"model",
        "effort":"high","profileId":null,"text":"First turn"
    });
    let chat = f.post("/api/chats", "owner", &first, StatusCode::OK).await;
    let retry = f.post("/api/chats", "owner", &first, StatusCode::OK).await;
    assert_eq!(retry["id"], chat["id"]);
    let mut conflicting = first.clone();
    conflicting["text"] = json!("A different prompt with the same request ID");
    f.post("/api/chats", "owner", &conflicting, StatusCode::CONFLICT)
        .await;
    let path = format!("/api/chats/{}", chat["id"].as_str().unwrap());
    f.get(&path, "other", StatusCode::NOT_FOUND).await;
    assert_eq!(
        f.get("/api/chats", "other", StatusCode::OK).await["chats"],
        json!([])
    );
    let messages = f.finished(&path, 1).await;
    assert_eq!(messages[0]["text"], first["text"]);
    assert_eq!(messages[1]["role"], "assistant");

    let post_path = format!("{path}/messages");
    let second = json!({"requestId":id(),"text":"Second turn"});
    f.post(&post_path, "other", &second, StatusCode::NOT_FOUND)
        .await;
    f.post(&post_path, "owner", &second, StatusCode::OK).await;
    let history = f.finished(&path, 2).await;
    f.post(&post_path, "owner", &second, StatusCode::OK).await;
    let retried = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(retried["chat"]["status"], "idle");
    assert_eq!(retried["messages"], history);
    assert_eq!(retried["queue"], json!([]));
    assert_eq!(history.as_array().unwrap().len(), 4);
    assert_eq!(history[1]["text"], messages[1]["text"]);
    assert_eq!(history[2]["text"], second["text"]);
    assert_eq!(history[3]["role"], "assistant");

    let log = f.log.lock().await;
    assert_eq!(log.sessions.len(), 1);
    assert_eq!(log.turns.len(), 2);
    assert_ne!(log.turns[0].0, log.turns[1].0);
    for (i, (run, command)) in log.turns.iter().enumerate() {
        assert_eq!(command["continuation"], ["start", "resume"][i]);
        assert_eq!(command["input"]["text"], history[i * 2]["text"]);
        assert_eq!(
            command["selection"],
            json!({"model":"model","reasoningEffort":"high"})
        );
        assert_eq!(history[i * 2 + 1]["text"], format!("Answer to {run}"));
    }
    drop(log);
    f.shutdown(worker).await;
}

#[tokio::test]
async fn waiting_for_capacity_can_be_cancelled_before_native_admission() {
    let f = Fixture::new().await;
    f.one_slot().await;
    f.log.lock().await.scenario = Scenario::KeepRunning;
    let active = f.new_chat("Occupy the only slot").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    f.wait_for(&active, |v| v["chat"]["status"] == "running")
        .await;
    let waiting = f.new_chat("Remove before launch").await;
    let queued = f
        .wait_for(&waiting, |v| {
            v["queue"][0]["reason"]
                .as_str()
                .is_some_and(|s| s.contains("лимит"))
        })
        .await;
    assert_eq!(queued["chat"]["status"], "queued");
    let job = queued["queue"][0]["id"].as_str().unwrap();
    let cancel = Request::delete(format!("{waiting}/queue/{job}"))
        .header(header::AUTHORIZATION, "Bearer owner")
        .header("X-Harness-Request", "1")
        .body(Body::empty())
        .unwrap();
    f.send(cancel, StatusCode::OK).await;
    f.log.lock().await.scenario = Scenario::Complete;
    f.finished(&active, 1).await;
    let cancelled = f.get(&waiting, "owner", StatusCode::OK).await;
    assert_eq!(cancelled["queue"], json!([]));
    assert_eq!(cancelled["messages"], json!([]));
    assert_eq!(f.log.lock().await.turns.len(), 1);
    f.shutdown(worker).await;
}

#[tokio::test]
async fn selected_model_follows_a_starting_handoff_before_its_first_snapshot() {
    let f = Fixture::new().await;
    let path = f.new_chat("Switch").await;
    sqlx::query(
        "UPDATE jobs SET state='starting', selection=json_set(selection,'$.model','reviewer')",
    )
    .execute(&f.app.db)
    .await
    .unwrap();
    assert_eq!(
        f.get(&path, "owner", StatusCode::OK).await["chat"]["model"],
        "reviewer"
    );
    f.post(
        &format!("{path}/messages"),
        "owner",
        &json!({"text":"Also check this","requestId":id()}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        f.get(&path, "owner", StatusCode::OK).await["queue"][0]["model"],
        "reviewer"
    );
    f.app.db.close().await;
}

#[tokio::test]
async fn restart_after_unknown_admission_reconciles_without_resubmitting() {
    let f = Fixture::new().await;
    f.log.lock().await.scenario = Scenario::LoseReplies;
    let path = f.new_chat("Recover the original native run").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    f.wait_for(&path, |v| v["chat"]["error"].is_string()).await;
    worker.abort();
    let _ = worker.await;
    f.log.lock().await.scenario = Scenario::Complete;
    sqlx::query("UPDATE jobs SET retry_at=0")
        .execute(&f.app.db)
        .await
        .unwrap();
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    f.finished(&path, 1).await;
    assert_eq!(f.log.lock().await.turns.len(), 1);
    f.shutdown(worker).await;
}

#[tokio::test]
async fn decision_cannot_follow_a_chat_to_a_different_run() {
    let f = Fixture::new().await;
    let path = f.new_chat("First question").await;
    let current = id();
    let snapshot = json!({"generation":current,"revision":"3",
        "pending":[{"id":"approval","revision":"1","kind":"approval","delivery":"continue_run"}]});
    sqlx::query("UPDATE jobs SET state='running',pending=1,snapshot=?")
        .bind(snapshot.to_string())
        .execute(&f.app.db)
        .await
        .unwrap();
    let page = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(page["pending"][0]["generation"], current);
    let run = page["pending"][0]["runId"].as_str().unwrap();
    for (r, g) in [(id(), current.clone()), (run.to_owned(), id())] {
        let payload = json!({"requestId":id(),"runId":r,"generation":g,
            "decisionId":"approval","decisionRevision":"1","response":{"kind":"approval","decision":"allow"}});
        f.post(
            &format!("{path}/respond"),
            "owner",
            &payload,
            StatusCode::CONFLICT,
        )
        .await;
    }
    f.app.db.close().await;
}

#[tokio::test]
async fn rejected_start_releases_capacity_instead_of_retrying_forever() {
    let f = Fixture::new().await;
    f.one_slot().await;
    f.log.lock().await.scenario = Scenario::RejectStart;
    let rejected = f.new_chat("Rejected input").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let failed = f
        .wait_for(&rejected, |v| v["chat"]["status"] == "error")
        .await;
    assert_eq!(failed["messages"][0]["failed"], true);
    assert_eq!(failed["queue"], json!([]));
    f.log.lock().await.scenario = Scenario::Complete;
    let next = f.new_chat("Valid input").await;
    f.finished(&next, 1).await;
    let log = f.log.lock().await;
    assert_eq!(log.turns.len(), 2);
    assert_eq!(log.turns[1].1["input"]["text"], "Valid input");
    drop(log);
    f.shutdown(worker).await;
}

#[tokio::test]
async fn denied_run_read_keeps_the_run_active_until_confirmed() {
    let f = Fixture::new().await;
    f.log.lock().await.scenario = Scenario::ReadDenied;
    let path = f.new_chat("Only once").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let denied = f.wait_for(&path, |v| v["chat"]["error"].is_string()).await;
    assert_eq!(denied["chat"]["status"], "running");
    assert_eq!(
        denied["chat"]["error"],
        "Нет доступа к состоянию запуска. Проверьте права Harness на доступ к провайдеру. Остановка не подтверждена."
    );
    assert!(denied["automaticStop"].is_null());
    assert_eq!(denied["recovery"]["stopping"], false);
    assert!(!denied.to_string().contains("private reason"));

    f.log.lock().await.scenario = Scenario::Complete;
    let job = denied["recovery"]["job"].as_str().unwrap();
    f.post(
        &format!("{path}/runs/{job}/check"),
        "owner",
        &json!({}),
        StatusCode::OK,
    )
    .await;
    f.finished(&path, 1).await;
    assert_eq!(f.log.lock().await.turns.len(), 1);
    f.shutdown(worker).await;
}

#[tokio::test]
async fn uncertain_start_and_lost_stop_receipt_replay_identical_stop_bytes() {
    let f = Fixture::new().await;
    f.log.lock().await.scenario = Scenario::LoseReplies;
    let path = f
        .new_chat("Stop before receiving the provider snapshot")
        .await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let unknown = f.wait_for(&path, |v| v["chat"]["error"].is_string()).await;
    assert_eq!(unknown["chat"]["status"], "running");
    f.post(&format!("{path}/stop"), "owner", &json!({}), StatusCode::OK)
        .await;
    let manual = f
        .wait_for(&path, |v| v["chat"]["status"] == "interrupted")
        .await;
    assert!(manual["automaticStop"].is_null());
    let log = f.log.lock().await;
    assert_eq!(log.turns.len(), 1);
    assert!(log.stops.len() >= 2);
    assert!(log.stops.windows(2).all(|pair| pair[0] == pair[1]));
    let stop: Value = serde_json::from_slice(&log.stops[0]).unwrap();
    assert!(Uuid::parse_str(stop["requestId"].as_str().unwrap()).is_ok());
    assert_eq!(stop["fenceIfNotAdmitted"]["sessionId"], log.sessions[0]);
    assert_eq!(
        stop["fenceIfNotAdmitted"]["startDigest"],
        providers::fingerprint(&log.turns[0].1)
    );
    // The first GET still said running. Never free the slot on a stop receipt alone.
    assert!(log.stop_polls >= 2);
    drop(log);
    f.shutdown(worker).await;
}

#[tokio::test]
async fn queued_switches_transfer_context_only_at_native_session_boundaries() {
    let f = Fixture::new().await;
    let path = f.new_chat("Design").await;
    let current = f.get(&path, "owner", StatusCode::OK).await;
    let messages = format!("{path}/messages");
    // Enqueue every selection before the worker sees the first turn. A comparison
    // with the active chat alone misses the return to the original model.
    for (model, text, context) in [
        ("reviewer", "Review", "last"),
        ("reviewer", "Refine", "last"),
        ("model", "Implement", "all"),
    ] {
        let body = json!({
            "requestId":id(),"connectionId":current["chat"]["connectionId"],
            "model":model,"effort":"high","text":text,"context":context
        });
        f.post(&messages, "owner", &body, StatusCode::OK).await;
    }
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let history = f.finished(&path, 4).await;
    let log = f.log.lock().await;
    assert_eq!(log.sessions.len(), 3);
    assert_ne!(log.sessions[0], log.sessions[2]);
    assert_eq!(log.turns.len(), 4);
    let turns = &log.turns;
    assert_eq!(turns[1].1["continuation"], "start");
    assert_eq!(turns[1].1["selection"]["model"], "reviewer");
    assert_eq!(
        turns[1].1["context"],
        json!([{"id":"general","text":api::DEFAULT_INSTRUCTIONS},{"id":"conversation","text":history[1]["text"]}])
    );
    assert_eq!(turns[2].1["continuation"], "resume");
    assert_eq!(
        turns[2].1["context"],
        json!([{"id":"general","text":api::DEFAULT_INSTRUCTIONS}])
    );
    assert_eq!(turns[3].1["continuation"], "start");
    assert_eq!(turns[3].1["selection"]["model"], "model");
    let mut context = context_text(&turns[3].1, "conversation");
    for message in history.as_array().unwrap().iter().take(6) {
        context = context
            .split_once(message["text"].as_str().unwrap())
            .unwrap()
            .1;
    }
    drop(log);
    f.shutdown(worker).await;
}
