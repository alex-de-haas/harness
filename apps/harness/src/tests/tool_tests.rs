use super::*;

const TARGET: &str = "/api/internal/apps/haas.harness/app-directory";

fn tools_core() -> Router {
    Router::new()
        .route(TARGET, get(async || Json(json!({"apps":[],"agents":{"revision":"fleet", "targets":[{
            "id":"hosty:core","offered":true,"deniedTools":[],
            "interfaces":[{"key":"default","readiness":"ready","url":"https://core.invalid/api/mcp"}]
        }]}}))))
        .route("/api/internal/apps/haas.harness/permissions",get(async || Json(json!({"granted":["apps.read"]}))))
        .route("/api/internal/apps/haas.harness/mcp/catalog/{target}",
            post(async |headers:HeaderMap, Param(target): Param<String>| {
                assert_eq!(target,"hosty:core");
                assert_eq!(headers["x-hosty-user-token"],"owner");
                assert!(!headers.contains_key("x-hosty-app-identity"));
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

#[tokio::test]
async fn global_policy_applies_on_native_resume_and_profile_skills_change_at_session_boundary() {
    let mut f = Fixture::new().await;
    // Keep the standard fixture routes, changing only the provider capabilities and the
    // Core discovery/management surface used by the Harness bridge.
    let agent = agent_routes(f.log.clone()).layer(from_fn(async |req: Request<Body>, next: Next| {
        if req.uri().path() == "/capabilities" {
            return Json(json!({"version":2,"capabilities":["session.resume","skills.catalog","mcp.core"]})).into_response();
        }
        next.run(req).await
    }));
    let origin = serve_local(core_routes(serve_local(agent).await)).await;
    f.app.core = Arc::new(hosty_app::Client::new(&origin, APP_ID, "service").unwrap());
    f.app.bridge = bridge::Bridge::new(&serve_local(tools_core()).await, "service").unwrap();
    f.api = router(f.app.clone(), f._dir.path().join("dist"));
    let worker = tokio::spawn(engine::serve(f.app.clone()));

    f.get("/api/mcp", "member", StatusCode::FORBIDDEN).await;
    let catalog = f.get("/api/mcp", "owner", StatusCode::OK).await;
    let core = &catalog["targets"][0];
    assert_eq!(catalog["providers"][0]["core"], true);
    assert_eq!(core["tools"][0]["group"], "Apps");
    assert!(core["tools"][0]["blocked"].is_null());
    let definition = &core["tools"][0]["definition"];
    let mut policy = json!({"default":"ask","targets":{"hosty:core":{
        "enabled":true,"identity":core["identity"],"rules":{"list_apps":{"mode":"run","definition":definition}}
    }}});
    let saved = put(&f, "/api/mcp", json!({"revision":"","policy":policy})).await;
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
