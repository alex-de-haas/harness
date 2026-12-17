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
    .route("/workspace-inspection/{id}/activation/list",post(async ||Json(json!([{"id":"active","apps":["example.app"],"authority":{"omit":true}}]))))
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
        Json(json!({"state":state}))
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
async fn real_worktree_revisions_and_recoverable_cleanup() {
    let (f, path, chat) = linked_area(platform()).await;
    let details = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(details["detail"]["id"], core_id());
    assert_eq!(
        details["activations"][0],
        json!({"id":"active","apps":["example.app"]})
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
