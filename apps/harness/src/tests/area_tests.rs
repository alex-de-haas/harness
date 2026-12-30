use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

async fn area(f: &Fixture) -> (String, String) {
    let chat = f.new_chat("start").await;
    let id = chat.trim_start_matches("/api/chats/").to_owned();
    let created = f
        .post(
            "/api/workspaces",
            "owner",
            &json!({"title":"Build","chatId":id}),
            StatusCode::OK,
        )
        .await;
    (
        format!("/api/workspaces/{}", created["id"].as_str().unwrap()),
        id,
    )
}

#[tokio::test]
async fn workspace_membership_and_confirmed_removal_are_owner_scoped() {
    let f = Fixture::new().await;
    let (path, chat) = area(&f).await;
    let detail = f.get(&path, "owner", StatusCode::OK).await;
    let id = &detail["workspace"]["id"];
    let list = f.get("/api/chats", "owner", StatusCode::OK).await;
    assert_eq!(list["chats"][0]["workspaceId"], *id);
    assert_eq!(list["workspaces"].as_array().unwrap().len(), 1);
    f.get(&path, "other", StatusCode::NOT_FOUND).await;
    f.post(
        "/api/workspaces",
        "other",
        &json!({"title":"steal","chatId":chat}),
        StatusCode::CONFLICT,
    )
    .await;
    f.post(
        "/api/workspaces",
        "owner",
        &json!({"title":"duplicate","chatId":chat}),
        StatusCode::CONFLICT,
    )
    .await;
    let second = f
        .post(
            "/api/chats",
            "owner",
            &json!({"workspaceId":id,"requestId":crate::id(),"text":"next",
        "model":"model","connectionId":list["chats"][0]["connectionId"]}),
            StatusCode::OK,
        )
        .await;
    let retained = f.new_chat("unrelated").await;
    let delete = format!("{path}/delete");
    f.post(
        &delete,
        "owner",
        &json!({"requestId":crate::id()}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let command = json!({"requestId":crate::id(),"confirmed":true});
    f.post(&delete, "other", &command, StatusCode::NOT_FOUND)
        .await;
    f.post(&delete, "owner", &command, StatusCode::OK).await;
    f.get(
        &format!("/api/chats/{chat}"),
        "owner",
        StatusCode::NOT_FOUND,
    )
    .await;
    f.get(
        &format!("/api/chats/{}", second["id"].as_str().unwrap()),
        "owner",
        StatusCode::NOT_FOUND,
    )
    .await;
    f.get(&retained, "owner", StatusCode::OK).await;
    assert_eq!(
        f.get("/api/chats", "owner", StatusCode::OK).await["workspaces"],
        json!([])
    );
}

fn core_id() -> String {
    "a".repeat(64)
}

#[tokio::test]
async fn native_preparation_requires_proof_before_moving_a_chat() {
    let session = id();
    let native = session.clone();
    let extra=Router::new()
        .route("/workspace-inspection",get(async move ||Json(json!({"workspaces":[
            {"id":core_id(),"owner":{"kind":"assistant","appId":"fixture.agent","reference":native},
             "name":"New feature","participation":{"revision":3,"sessions":[
               {"userId":"alice","sessionId":native,"appId":"fixture.agent","attached":true,"currentInstallation":false}
             ]}}]}))))
        .route("/sessions/{id}/workspace-association/{workspace}/recover-origin",post(
            async |Param((area,ws)):Param<(String,String)>,Json(input):Json<Value>|{
                assert_eq!(input["expectedRevision"],3);
                assert_eq!(input["provider"],provider_ref());
                assert_eq!(input["runs"].as_object().unwrap().values().next().unwrap(),"generation");
                Json(json!({"workspace":{"id":ws,"sessions":[{"userId":"alice","sessionId":area,"appId":APP_ID,"attached":true,"currentInstallation":true}]}}))
            }));
    let f =
        Fixture::with_routes(Router::new().nest("/api/internal/apps/haas.harness", extra)).await;
    let path = f.new_chat("question").await;
    let chat = path.trim_start_matches("/api/chats/");
    let job: String = sqlx::query_scalar("SELECT id FROM jobs WHERE chat=?")
        .bind(chat)
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    let snapshot = json!({"generation":"generation","tools":[{"name":"prepare_workspace"}]});
    let mut tx = f.app.db.begin().await.unwrap();
    sqlx::query(
        "UPDATE jobs SET state='succeeded',session_id=?,binding=?,command=?,snapshot=? WHERE id=?",
    )
    .bind(session)
    .bind(json!({"provider":provider_ref()}).to_string())
    .bind(json!({"mcp":{"targets":[{"target":{"kind":"core"}}]}}).to_string())
    .bind(snapshot.to_string())
    .bind(&job)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(
        areas::discovery::observe(&mut tx, &job, &snapshot, "succeeded")
            .await
            .is_ok()
    );
    tx.commit().await.unwrap();
    assert_eq!(
        f.get("/api/chats", "owner", StatusCode::OK).await["workspaces"],
        json!([])
    );
    let a = auth::Actor {
        user: "alice".into(),
        token: "owner".into(),
    };
    assert!(matches!(
        areas::discovery::recover(&f.app, &a, &job).await,
        Ok(true)
    ));
    let result = f.get("/api/chats", "owner", StatusCode::OK).await;
    assert_eq!(result["workspaces"][0]["coreId"], core_id());
    assert_eq!(
        result["chats"][0]["workspaceId"],
        result["workspaces"][0]["id"]
    );
}
fn tree_id() -> String {
    "b".repeat(64)
}

#[tokio::test]
async fn core_discovery_checks_the_actor_and_only_projects_source_metadata() {
    let responses = Router::new().route(
        "/workspace-core-target",
        get(async |h: HeaderMap| {
            assert_eq!(h[header::AUTHORIZATION], "Bearer service");
            if h["x-hosty-user-token"] != "owner" {
                return StatusCode::FORBIDDEN.into_response();
            }
            Json(
                json!({"available":true,"sourceRevision":"r1","sourceRef":"tag",
                "repositoryUrl":"private","connectionId":"private"}),
            )
            .into_response()
        }),
    );
    let f = Fixture::with_routes(Router::new().nest("/api/internal/apps/haas.harness", responses))
        .await;
    let url = "/api/workspace-apps";
    let data = f.get(url, "owner", StatusCode::OK).await;
    assert_eq!(
        data["core"],
        json!({"available":true,"sourceRevision":"r1","sourceRef":"tag"})
    );
    let other = f.get(url, "other", StatusCode::OK).await;
    assert_eq!(other["core"]["available"], false);
    assert!(other["core"]["sourceRef"].is_null());
    assert_eq!(other["apps"], data["apps"]);
    let legacy = Fixture::new().await.get(url, "owner", StatusCode::OK).await;
    assert_eq!(legacy, json!({"apps":data["apps"]}));
}

#[tokio::test]
async fn repository_picker_limits_the_response_and_reuses_the_saved_target_after_a_timeout() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let requests = seen.clone();
    let routes = Router::new()
        .route(
            "/workspace-repositories/connections",
            get(async |h: HeaderMap| {
                assert_eq!(h["x-hosty-user-token"], "owner");
                Json(json!({"connections":[{"id":"c","label":"Work","accountName":"team","hidden":"private"}],"canList":true}))
            }),
        )
        .route(
            "/workspace-repositories/query",
            post(async |Json(cmd): Json<Value>| {
                assert_eq!(cmd, json!({"connectionId":"c","page":2,"limit":50}));
                Json(json!({"repositories":[{"fullName":"team/catalog","visibility":"private","defaultBranch":"main","hidden":"private"}]}))
            }),
        )
        .route(
            "/sessions/{id}/workspaces",
            post(async move |Json(cmd): Json<Value>| {
                if cmd["appId"] == "example.app" {
                    return Json(json!({"workspaceId":core_id(),"id":tree_id()})).into_response();
                }
                let mut requests = requests.lock().await;
                requests.push(cmd);
                if requests.len() == 1 {
                    return StatusCode::BAD_GATEWAY.into_response();
                }
                Json(json!({"id":tree_id(),"workspaceId":core_id(),"apps":[],"state":"active",
                    "standaloneRepository":"team/catalog","targetBranch":"review"})).into_response()
            }),
        );
    let (f, path, _) = linked_area(routes).await;
    let accounts = f
        .get("/api/workspace-github", "owner", StatusCode::OK)
        .await;
    assert_eq!(accounts["canList"], true);
    assert!(accounts["connections"][0].get("hidden").is_none());
    let list = f
        .get(
            "/api/workspace-github/list?connection=c&page=2",
            "owner",
            StatusCode::OK,
        )
        .await;
    assert_eq!(list["repositories"][0]["fullName"], "team/catalog");
    assert!(list["repositories"][0].get("hidden").is_none());
    let attach = format!("{path}/repositories");
    let target = json!({"kind":"repository","connectionId":"c","repository":"team/catalog"});
    let request = id();
    let mut command = json!({"requestId":request, "workspaceId":"foreign",
        "target":target, "targetBranch":"review", "path":"/untrusted"});
    f.post(&attach, "other", &command, StatusCode::NOT_FOUND)
        .await;
    command["target"]["repository"] = json!("team/..");
    f.post(&attach, "owner", &command, StatusCode::BAD_REQUEST)
        .await;
    command["target"] = target.clone();
    f.post(&attach, "owner", &command, StatusCode::BAD_GATEWAY)
        .await;
    let ws = &f.get("/api/chats", "owner", StatusCode::OK).await["workspaces"][0];
    assert_eq!(ws["pendingAppId"], "github:team/catalog");
    command["target"]["connectionId"] = json!("other");
    f.post(&attach, "owner", &command, StatusCode::CONFLICT)
        .await;
    f.post(
        &attach,
        "owner",
        &json!({"target":{"kind":"repository","repository":"team/catalog"},"requestId":id()}),
        StatusCode::OK,
    )
    .await;
    let requests = seen.lock().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
    assert_eq!(requests[0]["workspaceId"], core_id());
    assert_eq!(requests[0]["requestId"], request);
    assert_eq!(requests[0]["target"], target);
    assert_eq!(requests[0]["targetBranch"], "review");
    assert!(requests[0].get("path").is_none());
}

fn core_tree() -> Value {
    json!({"id":tree_id(),"workspaceId":core_id(),"apps":[],"state":"active",
        "targetBranch":"main","branch":"feature","path":"/example",
        "core":{"sourceRevision":"r1","projectPath":"Example.csproj"}})
}

#[tokio::test]
async fn native_preparation_refreshes_an_existing_area_without_creating_another() {
    let calls = Arc::new(AtomicUsize::new(0));
    let routes = sources()
        .route(
            "/workspace-inspection",
            get(async move || {
                let attached = calls.fetch_add(1, Ordering::SeqCst) > 0;
                Json(json!({"workspaces":[{"id":core_id(),"worktrees":[
                    {"id":tree_id(),"apps":[{"appId":"example.app"}],"core":attached}
                ]}]}))
            }),
        )
        .route(
            "/workspace-inspection/{id}/participants",
            get(async || Json(json!({"id":core_id(),"revision":1}))),
        );
    let (f, path, chat) = linked_area(routes).await;
    let before = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(before["detail"]["worktrees"][0]["core"], false);
    f.log.lock().await.scenario = Scenario::PrepareWorkspace;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    f.finished(&format!("/api/chats/{chat}"), 1).await;
    let after = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(after["detail"]["worktrees"][0]["core"], true);
    assert_eq!(after["workspace"]["id"], before["workspace"]["id"]);
    assert_eq!(after["workspace"]["coreId"], core_id());
    f.shutdown(worker).await;
}

#[tokio::test]
async fn ambiguous_core_retry_cannot_succeed_on_an_unrelated_receipt() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let routes = Router::new().route(
        "/sessions/{id}/workspaces",
        post(async move || {
            if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                StatusCode::BAD_GATEWAY
            } else {
                StatusCode::CONFLICT
            }
        })
        .get(async || {
            let mut tree = core_tree();
            tree["operations"] = json!([{"id":id(),"kind":"prepare","state":"succeeded"}]);
            Json(json!({"workspaces":[tree]}))
        }),
    );
    let f =
        Fixture::with_routes(Router::new().nest("/api/internal/apps/haas.harness", routes)).await;
    let (path, _) = area(&f).await;
    for status in [StatusCode::BAD_GATEWAY, StatusCode::CONFLICT] {
        f.post(
            &format!("{path}/repositories"),
            "owner",
            &json!({"requestId":id(),"target":{"kind":"core"}}),
            status,
        )
        .await;
    }
    let ws = &f.get("/api/chats", "owner", StatusCode::OK).await["workspaces"][0];
    assert!(ws["pendingAppId"].is_null());
    assert_eq!(ws["coreId"], core_id());
}

#[tokio::test]
async fn core_only_area_drives_agent_and_preview_from_the_bound_tree() {
    let calls = Arc::new(AtomicUsize::new(0));
    let reads = calls.clone();
    let routes = Router::new()
        .route(
            "/sessions/{id}/workspaces",
            post(async |Param(area): Param<String>, Json(cmd): Json<Value>| {
                assert_eq!(cmd["sessionId"], area);
                assert_eq!(cmd["name"], "Build");
                assert_eq!(cmd["target"], json!({"kind":"core","sourceRevision":"r1"}));
                assert_eq!(cmd["targetBranch"], "main");
                for key in ["workspaceId", "appId", "projectPath", "repositoryUrl"] {
                    assert!(cmd.get(key).is_none());
                }
                Json(core_tree())
            })
            .get(async move || {
                reads.fetch_add(1, Ordering::SeqCst);
                Json(json!({"workspaces":[core_tree()]}))
            }),
        )
        .route(
            "/workspace-inspection",
            get(async || {
                Json(json!({"workspaces":[{"id":core_id(),"worktrees":[
                    {"id":tree_id(),"apps":[],"core":true}
                ]}]}))
            }),
        )
        .route(
            "/workspace-inspection/{id}/participants",
            get(async || Json(json!({"id":core_id(),"revision":7}))),
        )
        .route(
            "/core-environments",
            post(async |Json(cmd): Json<Value>| {
                assert_eq!(cmd["worktreeIds"], json!([tree_id()]));
                assert_eq!(cmd["coreWorktreeId"], tree_id());
                assert_eq!(cmd["mode"], "source");
                assert!(cmd.get("projectPath").is_none());
                Json(json!({"id":"env"}))
            }),
        );
    let f =
        Fixture::with_routes(Router::new().nest("/api/internal/apps/haas.harness", routes)).await;
    let (path, chat) = area(&f).await;
    let attach = format!("{path}/repositories");
    let mut command = json!({"requestId":id(),"workspaceId":"foreign","repositoryUrl":"forged",
        "projectPath":"/untrusted","target":{"kind":"core","sourceRevision":"r1"},"targetBranch":"main"});
    f.post(&attach, "other", &command, StatusCode::NOT_FOUND)
        .await;
    command["appId"] = json!("example.app");
    f.post(&attach, "owner", &command, StatusCode::BAD_REQUEST)
        .await;
    command.as_object_mut().unwrap().remove("appId");
    f.post(&attach, "owner", &command, StatusCode::OK).await;
    let data = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(data["workspace"]["coreId"], core_id());
    assert_eq!(data["detail"]["worktrees"][0]["core"], true);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let actor = auth::Actor {
        user: "alice".into(),
        token: "owner".into(),
    };
    let mut launch = json!({});
    areas::prepare(&f.app, &actor, &chat, &mut launch)
        .await
        .unwrap();
    assert_eq!(
        launch["resources"],
        json!([{"kind":"worktree","id":tree_id(),"revision":"7"}])
    );
    assert!(
        launch["context"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"core\":true")
    );
    f.post(
        &format!("{path}/environments"),
        "owner",
        &json!({"requestId":id(),"label":"Test","projectPath":"/untrusted","coreWorktreeId":"foreign"}),
        StatusCode::OK,
    )
    .await;
}

#[tokio::test]
async fn core_preparation_preserves_the_original_request_and_existing_area_on_retry() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let requests = seen.clone();
    let request = id();
    let receipt = request.clone();
    let routes = Router::new().route(
        "/sessions/{id}/workspaces",
        post(async move |Json(cmd): Json<Value>| {
            if cmd["appId"] == "example.app" {
                return Json(json!({"workspaceId":core_id(),"id":tree_id()})).into_response();
            }
            let mut requests = requests.lock().await;
            requests.push(cmd);
            if requests.len() == 1 {
                StatusCode::BAD_GATEWAY
            } else {
                StatusCode::CONFLICT
            }
            .into_response()
        })
        .get(async move || {
            let mut tree = core_tree();
            tree["apps"] = json!([{"appId":"example.app"}]);
            tree["operations"] = json!([{"id":receipt,"kind":"prepare","state":"succeeded"}]);
            Json(json!({"workspaces":[tree]}))
        }),
    );
    let (f, path, _) = linked_area(routes).await;
    let attach = format!("{path}/repositories");
    let target = json!({"kind":"core","sourceRevision":"r1"});
    f.post(
        &attach,
        "owner",
        &json!({"target":target,"requestId":request,"targetBranch":"main","workspaceId":"forged"}),
        StatusCode::BAD_GATEWAY,
    )
    .await;
    let ws = &f.get("/api/chats", "owner", StatusCode::OK).await["workspaces"][0];
    assert_eq!(ws["pendingAppId"], "hosty:core");
    for (app, status) in [
        ("hosty:core", StatusCode::BAD_REQUEST),
        ("example.app", StatusCode::CONFLICT),
    ] {
        f.post(
            &attach,
            "owner",
            &json!({"appId":app,"requestId":id()}),
            status,
        )
        .await;
    }
    f.post(
        &attach,
        "owner",
        &json!({"target":{"kind":"core"},"requestId":id()}),
        StatusCode::OK,
    )
    .await;
    let ws = &f.get("/api/chats", "owner", StatusCode::OK).await["workspaces"][0];
    assert!(ws["pendingAppId"].is_null());
    assert_eq!(ws["coreId"], core_id());
    let requests = seen.lock().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["workspaceId"], core_id());
    assert_eq!(requests[0]["requestId"], request);
    assert_eq!(requests[0]["target"], target);
    assert_eq!(requests[0]["targetBranch"], "main");
    assert_eq!(requests[0], requests[1]);
}

fn sources() -> Router {
    Router::new()
    .route("/sessions/{id}/workspaces",post(async |Param(id):Param<String>,h:HeaderMap,Json(v):Json<Value>|{
        assert_eq!(h[header::AUTHORIZATION],"Bearer service");
        assert_eq!(h["x-hosty-user-token"],"owner");
        assert_eq!(v["sessionId"],id);
        assert_eq!(v["appId"],"example.app");
        Json(json!({"workspaceId":core_id(),"id":tree_id()}))
    }).get(async ||Json(json!({"workspaces":[{"workspaceId":core_id(),"id":tree_id(),"state":"active","path":"/example","branch":"feature"}]}))))
}
fn platform() -> Router {
    let attempts = Arc::new(AtomicUsize::new(0));
    sources()
    .route("/workspace-inspection",get(async ||Json(json!({"workspaces":[{"id":core_id(),"worktrees":[{"id":tree_id(),"pullRequests":[{"url":"https://github.com/org/repo/pull/42","historical":true}]}]}]}))))
    .route("/workspace-inspection/{id}/participants",get(async ||Json(json!({"id":core_id(),"revision":7}))))
    .route("/workspace-inspection/{id}/worktrees/{tree}",get(async ||Json(json!({"id":tree_id(),"workspaceId":core_id(),
        "pullRequests":[{"url":"https://github.com/org/repo/pull/42","historical":true,"observation":{"state":"merged"}}]}))))
    .route("/workspace-inspection/{id}/previews",get(async ||Json(json!({"environments":[{"id":"env","revision":8}],"applications":{}}))))
    .route("/workspace-inspection/{id}/activation/list",post(async ||Json(json!([{"id":"active","apps":["example.app"],"authority":{"omit":true},
        "preparationReleased":false,"coreInstance":"instance","coreSourceRevision":"rev"}]))))
    .route("/workspace-inspection/{id}/environments/env/stop",post(async |Json(v):Json<Value>|{
        assert_eq!(v["expectedRevision"],8);Json(json!({"state":"stopped"}))
    }))
    .route("/core-environments",post(async |Json(v):Json<Value>|{
        assert_eq!(v["worktreeIds"],json!([tree_id()]));
        assert_eq!(v["context"]["workspaceId"],core_id());
        assert!(v["projectPath"].is_null());
        Json(json!({"id":"env"}))
    }))
    .route("/workspace-inspection/{id}/delete",post(async move |Json(cmd):Json<Value>|{
        assert!(cmd["removeAttachedSessions"].is_null());
        let state=if attempts.fetch_add(1,Ordering::SeqCst)==0{"pending"}else{"removed"};
        Json(json!({"state":state,"errorCode":"workspace_io_failed","error":"/private/path"}))
    }))
}

#[tokio::test]
async fn consent_retries_identical_launch_and_never_approves_for_the_user() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let expected = json!({"requestId":id(),"label":"Test","worktreeIds":[tree_id()]});
    let original = expected.clone();
    let plan = expected.clone();
    let routes=Router::new()
        .route("/core-environments",post(async move |Json(cmd):Json<Value>|{
            assert_eq!(cmd,original);
            match attempts.fetch_add(1,Ordering::SeqCst){
                0=>(StatusCode::FORBIDDEN,Json(json!({"code":"environment_consent_required"}))),
                1=>(StatusCode::OK,Json(json!({"id":"approved"}))),
                _=>(StatusCode::FORBIDDEN,Json(json!({"code":"environment_worktree_forbidden"})))
            }
        }))
        .route("/core-environments/consent",post(async move |h:HeaderMap,Json(cmd):Json<Value>|{
            assert_eq!(h["x-hosty-user-token"],"owner");
            assert_eq!(cmd,plan);
            Json(json!({"approvalUrl":"https://core.test/review","environmentPlan":{"private":true}}))
        }));
    let origin = serve_local(Router::new().nest("/api/internal/apps/haas.harness", routes)).await;
    let bridge = bridge::Bridge::new(&origin, "service").unwrap();
    let review = bridge
        .install_environment("owner", &expected)
        .await
        .ok()
        .unwrap();
    assert_eq!(
        review,
        json!({"approvalUrl":"https://core.test/review","digest":providers::fingerprint(&expected)})
    );
    assert_eq!(
        bridge
            .install_environment("owner", &expected)
            .await
            .ok()
            .unwrap()["id"],
        "approved"
    );
    assert!(matches!(
        bridge.install_environment("owner", &expected).await,
        Err(Problem(StatusCode::FORBIDDEN, _))
    ));
}

#[tokio::test]
async fn partially_attached_app_can_retry_with_original_id_until_complete() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let request = id();
    let original = request.clone();
    let routes = Router::new().route(
        "/sessions/{id}/workspaces",
        post(async move |Json(cmd): Json<Value>| {
            assert_eq!(cmd["requestId"], original);
            let complete = attempts.fetch_add(1, Ordering::SeqCst) > 0;
            Json(
                json!({"workspaceId":core_id(),"preparation":{"complete":complete,
            "worktrees":[{"id":tree_id(),"apps":[{"appId":"demo"}]}]}}),
            )
        }),
    );
    let f =
        Fixture::with_routes(Router::new().nest("/api/internal/apps/haas.harness", routes)).await;
    let (path, _) = area(&f).await;
    let attach = format!("{path}/repositories");
    f.post(
        &attach,
        "owner",
        &json!({"appId":"demo","requestId":request}),
        StatusCode::CONFLICT,
    )
    .await;
    let ws = &f.get("/api/chats", "owner", StatusCode::OK).await["workspaces"][0];
    assert_eq!(ws["pendingAppId"], "demo");
    assert_eq!(ws["coreId"], core_id());
    f.post(
        &attach,
        "owner",
        &json!({"appId":"demo","requestId":id()}),
        StatusCode::OK,
    )
    .await;
    let ws = &f.get("/api/chats", "owner", StatusCode::OK).await["workspaces"][0];
    assert!(ws["pendingAppId"].is_null());
}

#[tokio::test]
async fn ambiguous_preparation_reconciles_the_original_allocation_before_unlocking() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let request = id();
    let original = request.clone();
    let routes = Router::new().route(
        "/sessions/{id}/workspaces",
        post(async move |Json(cmd): Json<Value>| {
            assert_eq!(cmd["requestId"], original);
            if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                StatusCode::BAD_GATEWAY
            } else {
                StatusCode::CONFLICT
            }
        })
        .get(async || Json(json!({"workspaces":[{"workspaceId":core_id()}]}))),
    );
    let f =
        Fixture::with_routes(Router::new().nest("/api/internal/apps/haas.harness", routes)).await;
    let (path, _) = area(&f).await;
    let attach = format!("{path}/repositories");
    f.post(
        &attach,
        "owner",
        &json!({"appId":"demo","requestId":request}),
        StatusCode::BAD_GATEWAY,
    )
    .await;
    f.post(
        &attach,
        "owner",
        &json!({"appId":"demo","requestId":id()}),
        StatusCode::CONFLICT,
    )
    .await;
    let ws = &f.get("/api/chats", "owner", StatusCode::OK).await["workspaces"][0];
    assert!(ws["pendingAppId"].is_null());
    assert_eq!(ws["coreId"], core_id());
}

async fn linked_area(routes: Router) -> (Fixture, String, String) {
    let f =
        Fixture::with_routes(Router::new().nest("/api/internal/apps/haas.harness", routes)).await;
    let (path, chat) = area(&f).await;
    f.post(
        &format!("{path}/repositories"),
        "owner",
        &json!({"requestId":id(),"appId":"example.app"}),
        StatusCode::OK,
    )
    .await;
    (f, path, chat)
}

async fn set_completion(f: &Fixture, path: &str, completed: bool, expected: StatusCode) {
    let request = Request::patch(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer owner")
        .header("X-Harness-Request", "1")
        .body(Body::from(json!({"completed":completed}).to_string()))
        .unwrap();
    f.send(request, expected).await;
}

#[tokio::test]
async fn closing_the_browser_does_not_interrupt_an_admitted_completion() {
    let started = Arc::new(Notify::new());
    let finish = Arc::new(Notify::new());
    let entered = started.clone();
    let release = finish.clone();
    let routes = sources()
        .route(
            "/workspace-inspection/{id}/workflow",
            get(async || Json(json!({"state":"in-progress","revision":0}))),
        )
        .route(
            "/workspace-inspection/{id}/workflow/complete",
            post(async move || {
                entered.notify_one();
                release.notified().await;
                Json(json!({"state":"completed","revision":1}))
            }),
        );
    let (f, path, chat) = linked_area(routes).await;
    sqlx::query("DELETE FROM jobs WHERE chat=?")
        .bind(chat)
        .execute(&f.app.db)
        .await
        .unwrap();
    tokio::select! {
        _ = set_completion(&f, &path, true, StatusCode::OK) => panic!("Core has not replied"),
        _ = started.notified() => {}
        _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("Core did not receive Complete"),
    }
    let list = f.get("/api/chats", "owner", StatusCode::OK).await;
    assert_eq!(list["workspaces"][0]["pendingWorkflow"], "complete");
    finish.notify_one();
    let _guard = f
        .app
        .views
        .writer(path.trim_start_matches("/api/workspaces/"))
        .await;
    let list = f.get("/api/chats", "owner", StatusCode::OK).await;
    assert_eq!(list["workspaces"][0]["completed"], true);
    assert!(list["workspaces"][0]["pendingWorkflow"].is_null());
}

#[tokio::test]
async fn lost_completion_reply_checks_core_before_leaving_the_chats_blocked() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let observed = attempts.clone();
    let routes = sources()
        .route(
            "/workspace-inspection/{id}/workflow",
            get(async move || {
                if observed.load(Ordering::SeqCst) == 0 {
                    Json(json!({"state":"in-progress","revision":0}))
                } else {
                    Json(json!({"state":"completed","revision":1}))
                }
            }),
        )
        .route(
            "/workspace-inspection/{id}/workflow/complete",
            post(async move || {
                attempts.fetch_add(1, Ordering::SeqCst);
                StatusCode::BAD_GATEWAY
            }),
        );
    let (f, path, chat) = linked_area(routes).await;
    sqlx::query("DELETE FROM jobs WHERE chat=?")
        .bind(chat)
        .execute(&f.app.db)
        .await
        .unwrap();
    set_completion(&f, &path, true, StatusCode::OK).await;
    let list = f.get("/api/chats", "owner", StatusCode::OK).await;
    assert_eq!(list["workspaces"][0]["completed"], true);
    assert!(list["workspaces"][0]["pendingWorkflow"].is_null());
}

#[tokio::test]
async fn completing_an_already_finished_workspace_only_reads_core() {
    let routes = sources().route(
        "/workspace-inspection/{id}/workflow",
        get(async || Json(json!({"state":"completed","revision":1}))),
    );
    let (f, path, chat) = linked_area(routes).await;
    sqlx::query("DELETE FROM jobs WHERE chat=?")
        .bind(chat)
        .execute(&f.app.db)
        .await
        .unwrap();
    set_completion(&f, &path, true, StatusCode::OK).await;
    let list = f.get("/api/chats", "owner", StatusCode::OK).await;
    assert_eq!(list["workspaces"][0]["completed"], true);
}

#[tokio::test]
async fn external_completion_preserves_the_queue_and_requires_a_newer_revision_for_recovery() {
    let routes = sources().route(
        "/workspace-inspection",
        get(async || {
            Json(json!({"workspaces":[
                {"id":core_id(),"workflow":{"state":"completed","revision":4}}
            ]}))
        }),
    );
    let (f, path, chat) = linked_area(routes).await;
    let actor = auth::Actor {
        user: "alice".into(),
        token: "owner".into(),
    };
    let area = path.trim_start_matches("/api/workspaces/");
    let status = async || {
        sqlx::query_as::<_, (bool, Option<String>)>(
            "SELECT completed,request FROM areas LEFT JOIN area_workflows ON area=id WHERE id=?",
        )
        .bind(area)
        .fetch_one(&f.app.db)
        .await
        .unwrap()
    };
    areas::reconcile(&f.app, &actor).await.unwrap();
    assert_eq!(status().await, (true, None));
    let queued: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE chat=? AND state='queued'")
            .bind(chat)
            .fetch_one(&f.app.db)
            .await
            .unwrap();
    assert_eq!(queued, 1, "external completion must preserve the queue");
    sqlx::query("UPDATE areas SET completed=0 WHERE id=?")
        .bind(area)
        .execute(&f.app.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO area_workflows VALUES(?,'original',4,'complete')")
        .bind(area)
        .execute(&f.app.db)
        .await
        .unwrap();
    areas::reconcile(&f.app, &actor).await.unwrap();
    assert_eq!(status().await, (false, Some("original".into())));
    sqlx::query("UPDATE area_workflows SET revision=3")
        .execute(&f.app.db)
        .await
        .unwrap();
    areas::reconcile(&f.app, &actor).await.unwrap();
    assert_eq!(status().await, (true, None));
}

#[tokio::test]
async fn completing_and_reopening_only_affects_messages_in_the_linked_chats() {
    let routes = sources()
        .route(
            "/workspace-inspection/{id}/workflow",
            get(async || Json(json!({"state":"completed","revision":1}))),
        )
        .route(
            "/workspace-inspection/{id}/workflow/resume",
            post(async || Json(json!({"state":"in-progress","revision":2}))),
        );
    let (f, path, first) = linked_area(routes).await;
    let second = f.new_chat("second").await;
    let other = f.new_chat("independent").await;
    sqlx::query("INSERT INTO area_chats(chat,area) SELECT ?,area FROM area_chats WHERE chat=?")
        .bind(second.trim_start_matches("/api/chats/"))
        .bind(&first)
        .execute(&f.app.db)
        .await
        .unwrap();
    let linked = [format!("/api/chats/{first}"), second];
    let send = async |chat: &str, status| {
        f.post(
            &format!("{chat}/messages"),
            "owner",
            &json!({"requestId":id(),"text":"next"}),
            status,
        )
        .await
    };
    set_completion(&f, &path, true, StatusCode::OK).await;
    for chat in &linked {
        let response = send(chat, StatusCode::CONFLICT).await;
        assert_eq!(response["error"], "Сначала возобновите рабочую область");
    }
    send(&other, StatusCode::OK).await;
    set_completion(&f, &path, false, StatusCode::OK).await;
    for chat in &linked {
        send(chat, StatusCode::OK).await;
    }
}

#[tokio::test]
async fn unconfirmed_completion_is_visible_and_retries_the_original_request() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let requests = seen.clone();
    let routes = sources()
        .route(
            "/workspace-inspection/{id}/workflow",
            get(async || Json(json!({"state":"in-progress","revision":2}))),
        )
        .route(
            "/workspace-inspection/{id}/workflow/complete",
            post(async move |Json(body): Json<Value>| {
                let mut requests = requests.lock().await;
                requests.push(body);
                if requests.len() == 1 {
                    return StatusCode::BAD_GATEWAY.into_response();
                }
                Json(json!({"state":"completed","revision":3})).into_response()
            }),
        );
    let (f, path, chat) = linked_area(routes).await;
    sqlx::query("DELETE FROM jobs WHERE chat=?")
        .bind(&chat)
        .execute(&f.app.db)
        .await
        .unwrap();
    set_completion(&f, &path, true, StatusCode::BAD_GATEWAY).await;
    let list = f.get("/api/chats", "owner", StatusCode::OK).await;
    assert_eq!(list["workspaces"][0]["pendingWorkflow"], "complete");
    assert_eq!(list["workspaces"][0]["completed"], false);
    set_completion(&f, &path, false, StatusCode::CONFLICT).await;
    set_completion(&f, &path, true, StatusCode::OK).await;
    let list = f.get("/api/chats", "owner", StatusCode::OK).await;
    assert_eq!(list["workspaces"][0]["completed"], true);
    assert!(list["workspaces"][0]["pendingWorkflow"].is_null());
    let requests = seen.lock().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["expectedRevision"], 2);
    assert_eq!(requests[0], requests[1]);
}

#[tokio::test]
async fn completion_checks_jobs_and_only_updates_local_state_after_core_confirms() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let routes = sources()
        .route(
            "/workspace-inspection/{id}/workflow",
            get(async move || {
                let state = if observed.load(Ordering::SeqCst) == 2 {
                    "completed"
                } else {
                    "in-progress"
                };
                Json(json!({"state":state,"revision":7}))
            }),
        )
        .route(
            "/workspace-inspection/{id}/workflow/{kind}",
            post(
                async move |Param((ws, kind)): Param<(String, String)>, Json(v): Json<Value>| {
                    assert_eq!(ws, core_id());
                    assert_eq!(v["expectedRevision"], 7);
                    assert!(v["requestId"].is_string());
                    match calls.fetch_add(1, Ordering::SeqCst) {
                        0 => (
                            StatusCode::CONFLICT,
                            Json(json!({"code":"workspace_dirty"})),
                        ),
                        1 => {
                            assert_eq!(kind, "complete");
                            (StatusCode::OK, Json(json!({"state":"completed"})))
                        }
                        _ => {
                            assert_eq!(kind, "resume");
                            (StatusCode::OK, Json(json!({"state":"in-progress"})))
                        }
                    }
                },
            ),
        );
    let (f, path, chat) = linked_area(routes).await;
    set_completion(&f, &path, true, StatusCode::CONFLICT).await;
    sqlx::query("DELETE FROM jobs WHERE chat=?")
        .bind(chat)
        .execute(&f.app.db)
        .await
        .unwrap();
    for (done, status) in [
        (false, StatusCode::CONFLICT),
        (true, StatusCode::OK),
        (false, StatusCode::OK),
    ] {
        set_completion(&f, &path, done || status == StatusCode::CONFLICT, status).await;
        let summary = f.get("/api/chats", "owner", StatusCode::OK).await;
        assert_eq!(summary["workspaces"][0]["completed"], done);
    }
}

#[tokio::test]
async fn progress_uses_the_bound_workspace_and_only_unambiguous_local_chats() {
    let routes = sources().route(
        "/workspace-inspection/{id}/progress",
        get(async |Param(ws): Param<String>, h: HeaderMap| {
            assert_eq!(ws, core_id());
            assert_eq!(h[header::AUTHORIZATION], "Bearer service");
            assert_eq!(h["x-hosty-user-token"], "owner");
            Json(json!({"workspaceId":ws,"allocation":"generation","revision":8,
                "progress":{"goal":"Ship","steps":[
                    {"id":"check","status":"in_progress","actor":{"id":"private","appId":"fixture.agent","sessionId":"s1"}},
                    {"id":"build","status":"in_progress","actor":{"appId":"another.agent","sessionId":"s1","chatId":"forged"}},
                    {"id":"review","status":"completed","actor":{"appId":"fixture.agent","sessionId":"s2"}},
                    {"id":"external","status":"blocked","actor":{"id":"private","label":"External"}},
                    {"id":"future","status":"pending"}
                ]}}))
        }),
    );
    let (f, path, chat) = linked_area(routes).await;
    let endpoint = format!("{path}/progress");
    f.get(&endpoint, "other", StatusCode::NOT_FOUND).await;
    let outside = f.new_chat("outside").await;
    let outside = outside.trim_start_matches("/api/chats/");
    for (chat, session) in [(chat.as_str(), "s1"), (outside, "s2")] {
        sqlx::query("UPDATE jobs SET session_id=?,binding=? WHERE chat=?")
            .bind(session)
            .bind(json!({"provider":provider_ref()}).to_string())
            .bind(chat)
            .execute(&f.app.db)
            .await
            .unwrap();
    }
    let view = f.get(&endpoint, "owner", StatusCode::OK).await;
    assert_eq!(view["revision"], 8);
    assert_eq!(view["allocation"], "generation");
    let steps = &view["progress"]["steps"];
    assert_eq!(steps[0]["actor"]["chatId"], chat);
    assert_eq!(steps[0]["actor"]["chatTitle"], "start");
    assert!(steps[0]["actor"]["id"].is_null());
    assert!(steps[1]["actor"]["chatId"].is_null());
    assert!(steps[2]["actor"]["chatId"].is_null());
    assert_eq!(steps[2]["actor"]["sessionId"], "s2");
    assert_eq!(steps[3]["actor"]["label"], "External");
    assert!(steps[4].get("actor").is_none());

    sqlx::query("INSERT INTO area_chats(area,chat) SELECT area,? FROM area_chats WHERE chat=?")
        .bind(outside)
        .bind(&chat)
        .execute(&f.app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET session_id='s1' WHERE chat=?")
        .bind(outside)
        .execute(&f.app.db)
        .await
        .unwrap();
    let view = f.get(&endpoint, "owner", StatusCode::OK).await;
    assert!(view["progress"]["steps"][0]["actor"]["chatId"].is_null());
}

#[tokio::test]
async fn progress_is_optional_but_core_errors_and_mismatches_are_not_hidden() {
    let status = Arc::new(Mutex::new(StatusCode::NOT_FOUND));
    let current = status.clone();
    let routes = sources().route(
        "/workspace-inspection/{id}/progress",
        get(async move || {
            (
                *current.lock().await,
                Json(json!({"workspaceId":tree_id(),"progress":null})),
            )
        }),
    );
    let (f, path, _) = linked_area(routes).await;
    let (local, _) = area(&f).await;
    let endpoint = format!("{path}/progress");
    assert_eq!(
        f.get(&endpoint, "owner", StatusCode::OK).await,
        json!({"progress":null})
    );
    for code in [StatusCode::FORBIDDEN, StatusCode::BAD_GATEWAY] {
        *status.lock().await = code;
        f.get(&endpoint, "owner", code).await;
    }
    *status.lock().await = StatusCode::OK;
    f.get(&endpoint, "owner", StatusCode::CONFLICT).await;
    assert_eq!(
        f.get(&format!("{local}/progress"), "owner", StatusCode::OK)
            .await,
        json!({"progress":null})
    );
}

#[tokio::test]
async fn missing_workspace_cleanup_is_local_confirmed_and_owner_scoped() {
    let deletes = Arc::new(AtomicUsize::new(0));
    let count = deletes.clone();
    let routes = sources()
        .route(
            "/workspace-inspection/{id}/delete/details",
            get(async |Param(ws): Param<String>| {
                assert_eq!(ws, core_id());
                StatusCode::NOT_FOUND
            }),
        )
        .route(
            "/workspace-inspection",
            get(async || Json(json!({"workspaces":[{"id":tree_id()}]}))),
        )
        .route(
            "/workspace-inspection/{id}/delete",
            post(async move || {
                count.fetch_add(1, Ordering::SeqCst);
                StatusCode::NOT_FOUND
            }),
        );
    let (f, path, chat) = linked_area(routes).await;
    let retained = f.new_chat("unrelated").await;
    let delete = format!("{path}/delete");
    let details = format!("{delete}/details");
    f.get(&details, "other", StatusCode::NOT_FOUND).await;
    assert_eq!(
        f.get(&details, "owner", StatusCode::OK).await,
        json!({"localOnly":true})
    );
    let mut command = json!({"requestId":id(),"localOnly":true});
    f.post(&delete, "owner", &command, StatusCode::BAD_REQUEST)
        .await;
    command["confirmed"] = json!(true);
    f.post(&delete, "other", &command, StatusCode::NOT_FOUND)
        .await;
    sqlx::query("UPDATE jobs SET state='running' WHERE chat=?")
        .bind(&chat)
        .execute(&f.app.db)
        .await
        .unwrap();
    f.post(&delete, "owner", &command, StatusCode::CONFLICT)
        .await;
    sqlx::query("UPDATE jobs SET state='cancelled' WHERE chat=?")
        .bind(&chat)
        .execute(&f.app.db)
        .await
        .unwrap();
    f.post(&delete, "owner", &command, StatusCode::OK).await;
    assert_eq!(deletes.load(Ordering::SeqCst), 0);
    f.get(&details, "owner", StatusCode::NOT_FOUND).await;
    f.get(
        &format!("/api/chats/{chat}"),
        "owner",
        StatusCode::NOT_FOUND,
    )
    .await;
    f.get(&retained, "owner", StatusCode::OK).await;
}

#[tokio::test]
async fn local_cleanup_rechecks_core_and_fails_closed_on_ambiguous_results() {
    let status = Arc::new(Mutex::new(StatusCode::NOT_FOUND));
    let details_status = status.clone();
    let inventory = Arc::new(Mutex::new(json!({"workspaces":[]})));
    let view = inventory.clone();
    let routes = sources()
        .route(
            "/workspace-inspection/{id}/delete/details",
            get(async move || (*details_status.lock().await, Json(json!({"trees":[]})))),
        )
        .route(
            "/workspace-inspection",
            get(async move || Json(view.lock().await.clone())),
        );
    let (f, path, chat) = linked_area(routes).await;
    let delete = format!("{path}/delete");
    let details = format!("{delete}/details");
    let command = json!({"requestId":id(),"localOnly":true,"confirmed":true});
    assert_eq!(
        f.get(&details, "owner", StatusCode::OK).await["localOnly"],
        true
    );
    for data in [json!({"workspaces":[{"id":core_id()}]}), json!({})] {
        *inventory.lock().await = data;
        f.post(&delete, "owner", &command, StatusCode::CONFLICT)
            .await;
        f.get(&details, "owner", StatusCode::CONFLICT).await;
    }
    *inventory.lock().await = json!({"workspaces":[]});
    for code in [StatusCode::FORBIDDEN, StatusCode::BAD_GATEWAY] {
        *status.lock().await = code;
        f.get(&details, "owner", code).await;
        f.post(&delete, "owner", &command, code).await;
    }
    *status.lock().await = StatusCode::OK;
    f.post(&delete, "owner", &command, StatusCode::CONFLICT)
        .await;
    assert_eq!(
        f.get(&details, "owner", StatusCode::OK).await,
        json!({"trees":[]})
    );
    f.get(&format!("/api/chats/{chat}"), "owner", StatusCode::OK)
        .await;
}

#[tokio::test]
async fn disconnected_activation_keeps_preparing_and_rejects_duplicate_apply() {
    let started = Arc::new(Notify::new());
    let finish = Arc::new(Notify::new());
    let entered = started.clone();
    let release = finish.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let routes = platform().route(
        "/workspace-inspection/{id}/activation/apply",
        post(async move |Json(cmd): Json<Value>| {
            assert_eq!(cmd["planDigest"], "review");
            count.fetch_add(1, Ordering::SeqCst);
            entered.notify_one();
            release.notified().await;
            Json(json!({"authority":"private"}))
        }),
    );
    let (f, path, _) = linked_area(routes).await;
    let apply = format!("{path}/activation/apply");
    let cmd = json!({"requestId":id(),"planDigest":"review","selection":{"coreSelected":false}});
    tokio::select! {
        _ = f.post(&apply, "owner", &cmd, StatusCode::OK) => panic!("Core has not replied"),
        _ = started.notified() => {}
        _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("Core did not receive apply"),
    }
    let detail = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(detail["activationPending"], true);
    let other = format!("{}-other", path.trim_start_matches("/api/workspaces/"));
    let _other = tokio::time::timeout(Duration::from_secs(2), f.app.views.writer(&other))
        .await
        .expect("a build must not block an unrelated workspace");
    f.post(&apply, "owner", &cmd, StatusCode::CONFLICT).await;
    finish.notify_one();
    let _guard = f
        .app
        .views
        .writer(path.trim_start_matches("/api/workspaces/"))
        .await;
    let detail = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(detail["activationPending"], false);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn rejected_apply_releases_the_panel_for_another_review() {
    let routes = platform().route(
        "/workspace-inspection/{id}/activation/apply",
        post(async || {
            (
                StatusCode::CONFLICT,
                Json(json!({"code":"activation_core_changed","message":"private"})),
            )
        }),
    );
    let (f, path, _) = linked_area(routes).await;
    let apply = format!("{path}/activation/apply");
    let cmd = json!({"requestId":id(),"planDigest":"review","selection":{"coreSelected":false}});
    for _ in 0..2 {
        let error = f.post(&apply, "owner", &cmd, StatusCode::CONFLICT).await;
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("Core перезапустился")
        );
        let view = f.get(&path, "owner", StatusCode::OK).await;
        assert_eq!(view["activationPending"], false);
    }
}

#[tokio::test]
async fn real_worktree_revisions_and_recoverable_cleanup() {
    let (f, path, chat) = linked_area(platform()).await;
    let details = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(details["detail"]["id"], core_id());
    assert_eq!(
        details["activations"][0],
        json!({"id":"active","apps":["example.app"],"preparationReleased":false,
            "coreInstance":"instance","coreSourceRevision":"rev"})
    );
    f.post(
        &format!("{path}/environments"),
        "owner",
        &json!({"requestId":id(),"label":"Test","projectPath":"/untrusted"}),
        StatusCode::OK,
    )
    .await;
    f.post(
        &format!("{path}/environments/env/stop"),
        "owner",
        &json!({"requestId":id(),"expectedRevision":8}),
        StatusCode::OK,
    )
    .await;
    let actor = auth::Actor {
        user: "alice".into(),
        token: "owner".into(),
    };
    let mut launch = json!({});
    assert!(
        areas::prepare(&f.app, &actor, &chat, &mut launch)
            .await
            .is_ok()
    );
    assert_eq!(
        launch["resources"],
        json!([{"kind":"worktree","id":tree_id(),"revision":"7"}])
    );
    assert!(
        launch["context"][0]["text"]
            .as_str()
            .unwrap()
            .contains(&core_id())
    );
    let delete = format!("{path}/delete");
    let confirm = json!({"confirmed":true,"requestId":id()});
    let pending = f.post(&delete, "owner", &confirm, StatusCode::OK).await;
    assert_eq!(pending["state"], "pending");
    assert!(pending["error"].as_str().unwrap().contains("файлы"));
    assert!(!pending.to_string().contains("/private/path"));
    f.post(
        &delete,
        "owner",
        &json!({"confirmed":true,"requestId":confirm["requestId"],"localOnly":true}),
        StatusCode::CONFLICT,
    )
    .await;
    let summary = f.get("/api/chats", "owner", StatusCode::OK).await;
    assert_eq!(
        summary["workspaces"][0]["deleteRequestId"],
        confirm["requestId"]
    );
    assert_eq!(summary["chats"][0]["id"], chat);
    assert_eq!(
        f.get(&format!("{delete}/details"), "owner", StatusCode::OK)
            .await["requestId"],
        confirm["requestId"]
    );
    f.post(
        &format!("/api/chats/{chat}/messages"),
        "owner",
        &json!({"text":"blocked","requestId":id()}),
        StatusCode::CONFLICT,
    )
    .await;
    f.post(&delete, "owner", &confirm, StatusCode::OK).await;
    f.get(&path, "owner", StatusCode::NOT_FOUND).await;
}

#[tokio::test]
async fn pulls_are_scoped_paginated_and_invalidated_by_core() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let f=Fixture::with_routes(Router::new()
        .nest("/api/internal/apps/haas.harness",platform())
        .route("/api/pull-requests",get(async |uri:Uri,h:HeaderMap|{
            assert!(uri.query().unwrap().contains("limit=100"));
            assert!(h.contains_key("x-hosty-app-identity"));
            Json(json!({"items":[],"cursor":"abc"}))
        }))
        .route("/api/pull-requests/repositories",get(async move ||{
            count.fetch_add(1,Ordering::SeqCst);Json(json!({"repositories":[{"id":"repo"}]}))
        }))
        .route("/api/pull-requests/refresh",post(async |Json(v):Json<Value>|{
            assert_eq!(v["repositories"],json!(["repo"]));Json(json!({"state":"queued"}))
        }))
        .route("/api/pull-requests/subscriptions",post(async ||Json(json!({"id":"c".repeat(32)}))))
        .route("/api/pull-requests/events",get(async ||"event: stream.ready\ndata: {}\n\nevent: pull-requests.changed\ndata: {}\n\n"))
    ).await;
    let (path, _) = area(&f).await;
    f.post(
        &format!("{path}/repositories"),
        "owner",
        &json!({"requestId":id(),"appId":"example.app"}),
        StatusCode::OK,
    )
    .await;
    for _ in 0..2 {
        let page = f.get("/api/pulls", "owner", StatusCode::OK).await;
        assert_eq!(page["linked"][0]["historical"], true);
    }
    let history = f.get("/api/pulls/linked", "owner", StatusCode::OK).await;
    assert_eq!(history["linked"][0]["observation"]["state"], "merged");
    f.get("/api/pulls?cursor=abc", "owner", StatusCode::OK)
        .await;
    f.get(
        "/api/pulls?cursor=abc%26limit%3D0",
        "owner",
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let other = f.get("/api/pulls", "other", StatusCode::OK).await;
    assert_eq!(other["linked"], json!([]));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        f.get("/api/pulls/events", "owner", StatusCode::OK).await["changed"],
        true
    );
    f.post("/api/pulls/refresh", "owner", &json!({}), StatusCode::OK)
        .await;
}
