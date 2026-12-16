use super::*;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

fn tools_core(state: Arc<AtomicU8>) -> Router {
    let source_state = state.clone();
    Router::new()
        .route("/api/internal/apps/haas.harness/mcp/sources", get(move |headers:HeaderMap| {
            let state = source_state.load(Ordering::Relaxed);
            async move {
                assert_eq!(headers["x-hosty-app-identity"],"owner");
                assert!(!headers.contains_key("x-hosty-user-token"));
                Json(json!({"sources":[{
                    "targetId":"fixture.notes","installationId":"notes-1","ready":true,"key":"default",
                    "displayName":"Notes","revision":"notes-1","enabled":true,"enabledTools":["read_note"]
                },{
                    "targetId":"hosty:core","ready":true,"key":"default","displayName":"Core",
                    "revision":state.to_string(),"enabled":state!=2,"enabledTools": if state==2 {vec![]} else {vec!["list_apps"]}
                }]}))
            }
        }))
        .route("/api/internal/apps/haas.harness/mcp/tools/{target}",
            get(move |headers:HeaderMap, uri:Uri, Param(target): Param<String>| {
                let mode = ["run","ask","disabled"][state.load(Ordering::Relaxed) as usize];
                async move {
                    assert_eq!(headers["x-hosty-app-identity"],"owner");
                    assert!(!headers.contains_key("x-hosty-user-token"));
                    assert_eq!(uri.query(), Some("key=default"));
                    if target == "fixture.notes" {
                        return Json(json!({"tools":[{"name":"read_note","mode":"ask","isNew":false,
                            "digest":"b".repeat(32),"definition":{"name":"read_note"}}]}));
                    }
                    assert_eq!(target,"hosty:core");
                    Json(json!({"tools":[{"name":"list_apps","digest":"a".repeat(32),"mode":mode,
                        "isNew":false,"definition":{"name":"list_apps","_meta":{"io.hosty/core-tool":{
                            "feature":{"title":"Apps"},"authority":{"appPermission":"apps.read"}
                        }}}},{"name":"new_tool","digest":"c".repeat(32),"mode":"disabled",
                        "isNew":true,"definition":{"name":"new_tool"}}]}))
                }
            }))
        .route("/api/internal/apps/haas.harness/installations",
            post(async |headers:HeaderMap, Json(body):Json<Value>| {
                assert_eq!(headers["x-hosty-app-identity"],"owner");
                assert_eq!(body.as_object().unwrap().len(),1);
                assert!(Uuid::parse_str(body["mcpTools"]["requestId"].as_str().unwrap()).is_ok());
                assert_eq!(body["mcpTools"]["changes"],json!([{"targetId":"hosty:core",
                    "key":"default","name":"new_tool","mode":"disabled","digest":"c".repeat(32)}]));
                Json(json!({"id":"review","status":"draft"}))
            }))
        .route("/api/internal/apps/haas.harness/installations/review/submit",
            post(async |headers:HeaderMap,Json(body):Json<Value>| {
                assert_eq!(headers["x-hosty-app-identity"],"owner");
                assert_eq!(body,json!({}));
                Json(json!({"id":"review","status":"pending","approvalUrl":"https://core.test/review","plan":"private"}))
            }))
        .route("/api/internal/apps/haas.harness/installations/review",
            get(async |headers:HeaderMap| {
                assert_eq!(headers["x-hosty-app-identity"],"owner");
                Json(json!({"id":"review","status":"succeeded","plan":"private"}))
            }))
        .route("/api/internal/apps/haas.harness/skills",get(async |headers:HeaderMap| {
            assert!(!headers.contains_key("x-hosty-user-token"));
            Json(json!({"skills":[{"id":"a".repeat(64),"name":"review"}]}))
        }))
        .route("/api/skills/discover",post(async |headers:HeaderMap, Json(source): Json<Value>| {
            assert_eq!(headers["x-hosty-app-identity"],"owner");
            assert!(!headers.contains_key("x-hosty-user-token"));
            assert_eq!(source["repository"],"https://git.invalid/example");
            Json(json!({"commit":"c1","skills":[{"name":"review"}]}))
        }))
        .layer(from_fn(async |req: Request<Body>, next: Next| {
            assert_eq!(req.headers()[header::AUTHORIZATION],"Bearer service");
            next.run(req).await
        }))
}

async fn put(f: &Fixture, path: &str, body: Value) -> Value {
    f.send(
        Request::put(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, "Bearer owner")
            .header("X-Harness-Request", "1")
            .body(Body::from(body.to_string()))
            .unwrap(),
        StatusCode::OK,
    )
    .await
}

async fn tools_fixture(core: Router, mut f: Fixture, state: Arc<AtomicU8>) -> Fixture {
    let origin = serve_local(core).await;
    f.app.core = Arc::new(hosty_app::Client::new(&origin, APP_ID, "service").unwrap());
    f.app.bridge = bridge::Bridge::new(&serve_local(tools_core(state)).await, "service").unwrap();
    f.api = router(f.app.clone(), f._dir.path().join("dist"));
    f
}

async fn with_mcp_capability(capability: &'static str) -> (Fixture, Arc<AtomicU8>) {
    let f = Fixture::new().await;
    let agent = agent_routes(f.log.clone()).layer(from_fn(
        move |req: Request<Body>, next: Next| async move {
            if req.uri().path() == "/capabilities" {
                return Json(json!({
                    "version":2,"capabilities":["session.resume","skills.catalog",capability]
                }))
                .into_response();
            }
            next.run(req).await
        },
    ));
    let state = Arc::new(AtomicU8::new(0));
    (
        tools_fixture(core_routes(serve_local(agent).await), f, state.clone()).await,
        state,
    )
}

fn catalog_target<'a>(catalog: &'a Value, id: &str) -> &'a Value {
    catalog["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|target| target["id"] == id)
        .unwrap()
}

#[tokio::test]
async fn mcp_catalog_does_not_discover_or_authorize_providers() {
    // The SDK needs /agent/authorize to obtain the URL for /capabilities.
    // Record attempts even if the catalog handler swallows provider errors.
    let contacted = Arc::new(AtomicBool::new(false));
    let observed = contacted.clone();
    let core = core_routes(String::new()).layer(from_fn(move |req: Request<Body>, next: Next| {
        let observed = observed.clone();
        async move {
            let path = req.uri().path();
            if path.ends_with("/providers/agent") || path.ends_with("/agent/authorize") {
                observed.store(true, Ordering::Relaxed);
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            next.run(req).await
        }
    }));
    let f = tools_fixture(core, Fixture::new().await, Arc::new(AtomicU8::new(0))).await;
    f.get("/api/mcp", "member", StatusCode::FORBIDDEN).await;
    let catalog = f.get("/api/mcp", "owner", StatusCode::OK).await;
    assert!(!contacted.load(Ordering::Relaxed));
    assert!(catalog.get("providers").is_none());
    assert_eq!(catalog["policy"], json!({"default":"ask","targets":{}}));
    let core = catalog_target(&catalog, "hosty:core");
    let notes = catalog_target(&catalog, "fixture.notes");
    assert_eq!(core["tools"][0]["name"], "list_apps");
    assert_eq!(notes["tools"][0]["name"], "read_note");
}

#[tokio::test]
async fn only_core_can_change_managed_access() {
    let (f, _) = with_mcp_capability("mcp.core").await;
    let policy = json!({"default":"run","targets":{"hosty:core":{
        "enabled":true,"identity":"a".repeat(64),"rules":{}
    }}});
    // An old browser tab cannot update a target through the local workflow API.
    f.send(
        Request::put("/api/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, "Bearer owner")
            .header("X-Harness-Request", "1")
            .body(Body::from(
                json!({"revision":"","policy":policy}).to_string(),
            ))
            .unwrap(),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let body = json!({"requestId":id(),"changes":[{"targetId":"hosty:core",
        "key":"default","name":"new_tool","mode":"disabled","digest":"c".repeat(32)}]});
    let review = f
        .post("/api/mcp/access", "owner", &body, StatusCode::OK)
        .await;
    assert_eq!(
        review,
        json!({"id":"review","approvalUrl":"https://core.test/review"})
    );
    assert_eq!(
        f.get("/api/mcp/access/review", "owner", StatusCode::OK)
            .await,
        json!({"status":"succeeded"})
    );
    let current = f.get("/api/mcp", "owner", StatusCode::OK).await;
    assert_eq!(current["revision"], "");
    let tool = &catalog_target(&current, "hosty:core")["tools"][1];
    assert_eq!(tool["mode"], "disabled");
    assert_eq!(tool["isNew"], true);
    f.post(
        "/api/mcp/access",
        "owner",
        &json!({"id":"hosty:core"}),
        StatusCode::BAD_REQUEST,
    )
    .await;
}

#[tokio::test]
async fn reviewed_ceilings_never_inherit_legacy_defaults_or_local_target_rules() {
    for (capability, kind, name) in [
        ("mcp.core", "core", "list_apps"),
        ("mcp.apps", "app", "read_note"),
    ] {
        let (f, _) = with_mcp_capability(capability).await;
        let old_policy = json!({"default":"run","targets":{"hosty:core":{
            "enabled":true,"identity":"a".repeat(64),"rules":{"new_tool":{"mode":"run","definition":"c".repeat(64)}}
        }}});
        sqlx::query("INSERT INTO mcp_settings VALUES('alice','1',?)")
            .bind(old_policy.to_string())
            .execute(&f.app.db)
            .await
            .unwrap();
        let catalog = f.get("/api/mcp", "owner", StatusCode::OK).await;
        assert_eq!(catalog["policy"]["targets"], json!({}));
        let worker = tokio::spawn(engine::serve(f.app.clone()));
        let path = f.new_chat("Before settings").await;
        f.finished(&path, 1).await;
        {
            let log = f.log.lock().await;
            let targets = log.turns[0].1["mcp"]["targets"].as_array().unwrap();
            assert_eq!(targets.len(), 1);
            assert_eq!(targets[0]["target"]["kind"], kind);
            assert_eq!(targets[0]["tools"], json!([name]));
            assert!(targets[0].get("policy").is_none());
        }
        f.shutdown(worker).await;
    }
}

#[tokio::test]
async fn older_core_keeps_plain_chat_but_cannot_supply_a_legacy_mcp_grant() {
    let (mut f, _) = with_mcp_capability("mcp.core").await;
    let legacy = Router::new().route("/api/internal/apps/haas.harness/app-directory",get(async || {
        Json(json!({"agents":{"revision":"fleet", "targets":[{"id":"hosty:core","offered":true}]}}))
    }));
    f.app.bridge = bridge::Bridge::new(&serve_local(legacy).await, "service").unwrap();
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let path = f.new_chat("Older Core").await;
    f.finished(&path, 1).await;
    assert!(f.log.lock().await.turns[0].1.get("mcp").is_none());
    f.shutdown(worker).await;
}

#[tokio::test]
async fn queued_busy_retry_cannot_replay_revoked_mcp_access() {
    let (f, state) = with_mcp_capability("mcp.core").await;
    f.log.lock().await.scenario = Scenario::Busy;
    let path = f.new_chat("Busy").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let queued = f
        .wait_for(&path, |v| {
            v["queue"][0]["reason"] == "Все слоты провайдера заняты"
        })
        .await;
    // Keep exactly the same tool names, changing run to ask.
    state.store(1, Ordering::Relaxed);
    f.log.lock().await.scenario = Scenario::Complete;
    sqlx::query("UPDATE jobs SET retry_at=0 WHERE id=?")
        .bind(queued["queue"][0]["id"].as_str().unwrap())
        .execute(&f.app.db)
        .await
        .unwrap();
    f.wait_for(&path, |v| v["chat"]["status"] == "error").await;
    assert_eq!(f.log.lock().await.turns.len(), 1);
    f.shutdown(worker).await;
}

#[tokio::test]
async fn global_policy_applies_on_native_resume_and_profile_skills_change_at_session_boundary() {
    let (f, state) = with_mcp_capability("mcp.core").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));

    let catalog = f.get("/api/mcp", "owner", StatusCode::OK).await;
    let core = catalog_target(&catalog, "hosty:core");
    assert_eq!(core["tools"][0]["group"], "Apps");
    assert!(core["tools"][0]["blocked"].is_null());
    assert_eq!(core["tools"][0]["mode"], "run");
    let skills = f.get("/api/skills", "owner", StatusCode::OK).await;
    let first = &skills["skills"][0]["id"];
    let second = "b".repeat(64);
    let source = json!({"repository":"https://git.invalid/example"});
    assert_eq!(
        f.post("/api/skills/discover", "owner", &source, StatusCode::OK)
            .await["commit"],
        "c1"
    );
    f.post(
        "/api/skills/exports",
        "owner",
        &source,
        StatusCode::BAD_REQUEST,
    )
    .await;

    let catalog = f.get("/api/connections", "owner", StatusCode::OK).await;
    let mut profile = json!({"name":"reviewer","connectionId":catalog["connections"][0]["id"],
        "model":"model","effort":"high","instructions":"Review","skillIds":[first,second]});
    let created = f
        .post("/api/profiles", "owner", &profile, StatusCode::OK)
        .await;
    let request = json!({"requestId":id(),"connectionId":profile["connectionId"],"model":"model",
        "effort":"high","profileId":created["id"],"text":"Review"});
    let chat = f
        .post("/api/chats", "owner", &request, StatusCode::OK)
        .await;
    let path = format!("/api/chats/{}", chat["id"].as_str().unwrap());
    f.finished(&path, 1).await;
    {
        let log = f.log.lock().await;
        assert_eq!(
            log.session["configuration"]["skills"],
            json!([{"skillId":first},{"skillId":second}])
        );
        assert_eq!(
            log.turns[0].1["mcp"]["targets"][0]["tools"],
            json!(["list_apps"])
        );
    }

    state.store(2, Ordering::Relaxed);
    f.post(
        &format!("{path}/messages"),
        "owner",
        &json!({"requestId":id(),"text":"Again"}),
        StatusCode::OK,
    )
    .await;
    f.finished(&path, 2).await;
    {
        let log = f.log.lock().await;
        assert_eq!(log.sessions.len(), 1);
        assert!(log.turns[1].1.get("mcp").is_none());
    }

    profile["skillIds"] = json!([first]);
    put(
        &f,
        &format!("/api/profiles/{}", created["id"].as_str().unwrap()),
        profile,
    )
    .await;
    f.post(
        &format!("{path}/messages"),
        "owner",
        &json!({"requestId":id(),"text":"Only review"}),
        StatusCode::OK,
    )
    .await;
    f.finished(&path, 3).await;
    {
        let log = f.log.lock().await;
        assert_eq!(log.sessions.len(), 2);
        assert_eq!(
            log.session["configuration"]["skills"],
            json!([{"skillId":first}])
        );
    }
    f.shutdown(worker).await;
}
