use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

const TARGET: &str = "/api/internal/apps/haas.harness/app-directory";

fn tools_core() -> Router {
    Router::new()
        .route(TARGET, get(async || Json(json!({"apps":[],"agents":{"revision":"fleet", "targets":[{
            "id":"hosty:core","offered":true,"deniedTools":[],
            "interfaces":[{"key":"default","readiness":"ready","url":"https://core.invalid/api/mcp"}]
        },{
            "id":"fixture.notes","installationId":"notes-1","offered":true,"deniedTools":[],
            "interfaces":[{"key":"default","readiness":"ready","url":"https://notes.invalid/mcp"}]
        }]}}))))
        .route("/api/internal/apps/haas.harness/permissions",get(async || Json(json!({"granted":["apps.read"]}))))
        .route("/api/internal/apps/haas.harness/mcp/catalog/{target}",
            post(async |headers:HeaderMap, Param(target): Param<String>| {
                assert_eq!(headers["x-hosty-user-token"],"owner");
                assert!(!headers.contains_key("x-hosty-app-identity"));
                if target == "fixture.notes" {
                    return Json(json!({"tools":[{"name":"read_note"}]}));
                }
                assert_eq!(target,"hosty:core");
                Json(json!({"tools":[{"name":"list_apps","_meta":{"io.hosty/core-tool":{
                    "feature":{"title":"Apps"},"authority":{"appPermission":"apps.read"}
                }}}]}))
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

async fn tools_fixture(core: Router, mut f: Fixture) -> Fixture {
    let origin = serve_local(core).await;
    f.app.core = Arc::new(hosty_app::Client::new(&origin, APP_ID, "service").unwrap());
    f.app.bridge = bridge::Bridge::new(&serve_local(tools_core()).await, "service").unwrap();
    f.api = router(f.app.clone(), f._dir.path().join("dist"));
    f
}

async fn with_mcp_capability(capability: &'static str) -> Fixture {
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
    tools_fixture(core_routes(serve_local(agent).await), f).await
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
    let f = tools_fixture(core, Fixture::new().await).await;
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
async fn approved_mcp_targets_inherit_the_default_without_local_opt_in() {
    for (capability, kind) in [("mcp.core", "core"), ("mcp.apps", "app")] {
        let f = with_mcp_capability(capability).await;
        let worker = tokio::spawn(engine::serve(f.app.clone()));
        let path = f.new_chat("Before settings").await;
        f.finished(&path, 1).await;
        {
            let log = f.log.lock().await;
            let targets = log.turns[0].1["mcp"]["targets"].as_array().unwrap();
            assert_eq!(targets.len(), 1);
            assert_eq!(targets[0]["target"]["kind"], kind);
            assert_eq!(targets[0]["policy"]["default"], "ask");
        }

        let catalog = f.get("/api/mcp", "owner", StatusCode::OK).await;
        let policy = json!({"default":"run","targets":{}});
        let saved = put(
            &f,
            "/api/mcp",
            json!({"revision":catalog["revision"],"policy":policy}),
        )
        .await;
        let current = f.get("/api/mcp", "owner", StatusCode::OK).await;
        assert_eq!(current["revision"], saved["revision"]);
        assert_eq!(current["policy"], policy);
        for turn in 2..=3 {
            f.post(
                &format!("{path}/messages"),
                "owner",
                &json!({"requestId":id(),"text":"Again"}),
                StatusCode::OK,
            )
            .await;
            f.finished(&path, turn).await;
            let log = f.log.lock().await;
            assert_eq!(log.sessions.len(), 1);
            let targets = log.turns[turn - 1].1["mcp"]["targets"].as_array().unwrap();
            assert_eq!(targets.len(), 1);
            assert_eq!(targets[0]["target"]["kind"], kind);
            assert_eq!(targets[0]["policy"]["default"], "run");
        }
        f.shutdown(worker).await;
    }
}

#[tokio::test]
async fn queued_busy_retry_cannot_replay_revoked_mcp_access() {
    let f = with_mcp_capability("mcp.core").await;
    f.log.lock().await.scenario = Scenario::Busy;
    let path = f.new_chat("Busy").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let queued = f
        .wait_for(&path, |v| {
            v["queue"][0]["reason"] == "Все слоты провайдера заняты"
        })
        .await;
    let catalog = f.get("/api/mcp", "owner", StatusCode::OK).await;
    let core = catalog_target(&catalog, "hosty:core");
    let policy = json!({"default":"ask","targets":{"hosty:core":{
        "enabled":true,"identity":core["identity"],"rules":{
            "list_apps":{"mode":"disabled","definition":core["tools"][0]["definition"]}
        }
    }}});
    put(
        &f,
        "/api/mcp",
        json!({"revision":catalog["revision"],"policy":policy}),
    )
    .await;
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
    let f = with_mcp_capability("mcp.core").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));

    let catalog = f.get("/api/mcp", "owner", StatusCode::OK).await;
    let core = catalog_target(&catalog, "hosty:core");
    assert_eq!(core["tools"][0]["group"], "Apps");
    assert!(core["tools"][0]["blocked"].is_null());
    let definition = &core["tools"][0]["definition"];
    let mut policy = json!({"default":"ask","targets":{"hosty:core":{
        "enabled":true,"identity":core["identity"],"rules":{"list_apps":{"mode":"run","definition":definition}}
    }}});
    let saved = put(
        &f,
        "/api/mcp",
        json!({"revision":catalog["revision"],"policy":policy}),
    )
    .await;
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
            log.turns[0].1["mcp"]["targets"][0]["policy"]["tools"]["list_apps"],
            json!({"mode":"run","definition":definition})
        );
    }

    policy["targets"]["hosty:core"]["rules"]["list_apps"]["mode"] = json!("disabled");
    put(
        &f,
        "/api/mcp",
        json!({"revision":saved["revision"],"policy":policy}),
    )
    .await;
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
        assert_eq!(
            log.turns[1].1["mcp"]["targets"][0]["policy"]["tools"]["list_apps"],
            json!({"mode":"disabled"})
        );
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
