use super::*;
use futures_util::StreamExt;

async fn events(f: &Fixture) -> axum::body::BodyDataStream {
    let request = Request::get("/api/sidebar/events")
        .header(header::AUTHORIZATION, "Bearer owner")
        .body(Body::empty())
        .unwrap();
    let response = f.api.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    response.into_body().into_data_stream()
}

async fn frame(stream: &mut axum::body::BodyDataStream, name: &str) -> Value {
    let bytes = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(text.contains(&format!("event: {name}")), "{text}");
    serde_json::from_str(
        text.lines()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn sidebar_publishes_only_committed_changes_for_the_current_owner() {
    let f = Fixture::new().await;
    f.get("/api/sidebar/events", "", StatusCode::UNAUTHORIZED)
        .await;
    f.get("/api/sidebar", "", StatusCode::UNAUTHORIZED).await;
    let mut stream = events(&f).await;
    assert_eq!(frame(&mut stream, "snapshot").await["chats"], json!([]));
    sqlx::raw_sql(r#"INSERT INTO chats(id,owner,title,selection,updated) VALUES
        ('c','alice','Visible','{}','1'),('b','bob','Private','{}','1');
        INSERT INTO jobs(id,chat,selection,text,context,state,reason,snapshot,pending)
        VALUES('j','c','{}','private prompt','','running','','{"pending":[{"id":"q","kind":"approval"}]}',1);"#)
        .execute(&f.app.db).await.unwrap();
    let patch = frame(&mut stream, "patch").await;
    assert_eq!(patch["chats"]["updated"][0]["pendingCount"], 1);
    assert_eq!(patch["chats"]["updated"].as_array().unwrap().len(), 1);
    assert!(!patch.to_string().contains("private prompt"));
    let mut tx = f.app.db.begin().await.unwrap();
    sqlx::query("UPDATE jobs SET pending=0")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    sqlx::query("UPDATE chats SET title='hidden' WHERE id='b'")
        .execute(&f.app.db)
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(200), stream.next())
            .await
            .is_err()
    );
    sqlx::query("UPDATE jobs SET pending=0")
        .execute(&f.app.db)
        .await
        .unwrap();
    let changed = frame(&mut stream, "patch").await;
    assert_eq!(changed["chats"]["updated"][0]["pendingCount"], 0);
    sqlx::query("UPDATE jobs SET snapshot='{}'")
        .execute(&f.app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE chats SET updated='2' WHERE id='c'")
        .execute(&f.app.db)
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(200), stream.next())
            .await
            .is_err()
    );
    sqlx::query("DELETE FROM chats WHERE id='c'")
        .execute(&f.app.db)
        .await
        .unwrap();
    assert_eq!(
        frame(&mut stream, "patch").await["chats"]["removed"],
        json!(["c"])
    );
}

#[tokio::test]
async fn sidebar_picks_up_external_completion_and_resume_without_changing_core() {
    let completed = format!("{:064x}", 1);
    let resumed = format!("{:064x}", 2);
    let view = json!({"workspaces":[
        {"id":completed,"state":"active","workflow":{"state":"completed","revision":1}},
        {"id":resumed,"state":"active","workflow":{"state":"in-progress","revision":2}},
    ]});
    let f = Fixture::with_routes(Router::new().route(
        "/api/internal/apps/haas.harness/workspace-inspection",
        get(async move |headers: HeaderMap| {
            assert_eq!(headers["x-hosty-user-token"], "owner");
            Json(view)
        }),
    ))
    .await;
    sqlx::query(
        "INSERT INTO areas(id,owner,title,updated,core_id,completed,pinned) VALUES
         ('a','alice','Movies','1',?,0,1), ('b','alice','Resume','1',?,1,0)",
    )
    .bind(completed)
    .bind(resumed)
    .execute(&f.app.db)
    .await
    .unwrap();
    let mut stream = events(&f).await;
    let snapshot = frame(&mut stream, "snapshot").await;
    assert_eq!(snapshot["workspaces"][0]["completed"], false);
    assert_eq!(snapshot["workspaces"][1]["completed"], true);
    let mut changed = HashMap::new();
    while changed.len() < 2 {
        let patch = frame(&mut stream, "patch").await;
        for area in patch["workspaces"]["updated"].as_array().unwrap() {
            changed.insert(
                area["id"].as_str().unwrap().to_owned(),
                area["completed"].clone(),
            );
        }
    }
    assert_eq!(changed["a"], true);
    assert_eq!(changed["b"], false);
    let list = f.get("/api/chats", "owner", StatusCode::OK).await;
    assert_eq!(list["workspaces"][0]["completed"], true);
    assert_eq!(list["workspaces"][1]["completed"], false);
}

#[tokio::test]
async fn fallback_snapshot_waits_for_the_workflow_when_badges_arrive_first() {
    let key = "a".repeat(64);
    let core = key.clone();
    let badges = format!("data: {}\n\n", json!({(key.as_str()):null}));
    let routes = Router::new()
        .route(
            "/workspace-inspection",
            get(async move || {
                tokio::time::sleep(Duration::from_millis(100)).await;
                Json(json!({"workspaces":[{"id":core,"workflow":{"state":"completed","revision":1}}]}))
            }),
        )
        .route(
            "/workspace-inspection/summaries",
            post(async move || {
                let stream = futures_util::stream::once(async move {
                    Ok::<_, std::convert::Infallible>(badges)
                })
                .chain(futures_util::stream::pending());
                ([(header::CONTENT_TYPE, "text/event-stream")], Body::from_stream(stream))
            }),
        );
    let f =
        Fixture::with_routes(Router::new().nest("/api/internal/apps/haas.harness", routes)).await;
    sqlx::query(
        "INSERT INTO areas(id,owner,title,core_id,updated) VALUES('a','alice','Test',?,'1')",
    )
    .bind(key)
    .execute(&f.app.db)
    .await
    .unwrap();
    let result = f.get("/api/sidebar", "owner", StatusCode::OK).await;
    assert_eq!(result["workspaces"][0]["completed"], true);
}

#[tokio::test]
async fn reconciliation_ignores_unrelated_or_inconclusive_workflow_states() {
    let complete = json!({"state":"completed","revision":1});
    let paused = json!({"state":"in-progress","revision":2,"closure":"closed"});
    let open = json!({"state":"in-progress","revision":0});
    let deleting = json!({"state":"deleting","revision":2});
    let rows = [
        ("alice", "local", None, false, complete.clone()),
        ("bob", "other", Some(1), false, complete),
        ("alice", "paused", Some(2), true, paused),
        ("alice", "legacy", Some(3), true, Value::Null),
        ("alice", "plan", Some(4), false, open),
        ("alice", "deleting", Some(5), true, deleting),
    ];
    let entries: Vec<_> = rows
        .iter()
        .map(|(_, _, key, _, workflow)| {
            json!({"id":format!("{:064x}", key.unwrap_or_default()),"workflow":workflow,
                "progress":{"completed":5,"total":5}})
        })
        .collect();
    let f = Fixture::with_routes(Router::new().route(
        "/api/internal/apps/haas.harness/workspace-inspection",
        get(async move || Json(json!({"workspaces":entries}))),
    ))
    .await;
    for (owner, id, key, completed, _) in rows {
        sqlx::query("INSERT INTO areas(id,owner,title,core_id,completed,updated) VALUES(?,?,'Test',?,?,'old')")
            .bind(id).bind(owner).bind(key.map(|key| format!("{key:064x}"))).bind(completed)
            .execute(&f.app.db).await.unwrap();
    }
    let actor = auth::Actor {
        user: "alice".into(),
        token: "owner".into(),
    };
    areas::reconcile(&f.app, &actor).await.unwrap();
    let changed: Vec<String> = sqlx::query_scalar("SELECT id FROM areas WHERE updated<>'old'")
        .fetch_all(&f.app.db)
        .await
        .unwrap();
    assert!(changed.is_empty(), "{changed:?}");
}

#[tokio::test]
async fn sidebar_shares_one_scoped_core_stream_for_a_hundred_folders() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let f = Fixture::with_routes(Router::new().route("/api/internal/apps/haas.harness/workspace-inspection/summaries",
        post(async move |headers:HeaderMap, Json(body):Json<Value>| {
            count.fetch_add(1,Ordering::SeqCst);
            assert_eq!(headers["x-hosty-user-token"], "owner");
            let scope = body["workspaceIds"].as_array().unwrap();
            assert_eq!(scope.len(), 100);
            let data = json!({(scope[0].as_str().unwrap()):{"codeStatus":"draft","merged":2,"open":1,"drafts":1,"closed":0,
                "progress":{"completed":1,"skipped":0,"total":3},"title":"secret"}});
            let stream = futures_util::stream::once(async move {
                Ok::<_,std::convert::Infallible>(axum::response::sse::Event::default().data(data.to_string()))
            }).chain(futures_util::stream::pending());
            axum::response::Sse::new(stream)
        }))).await;
    let mut tx = f.app.db.begin().await.unwrap();
    for i in 0..100 {
        sqlx::query(
            "INSERT INTO areas(id,owner,title,updated,core_id) VALUES(?,'alice','Test','1',?)",
        )
        .bind(format!("a{i}"))
        .bind(format!("{i:064x}"))
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    let mut first = events(&f).await;
    let snapshot = frame(&mut first, "snapshot").await;
    assert_eq!(snapshot["workspaces"].as_array().unwrap().len(), 100);
    let patch = frame(&mut first, "patch").await;
    let rows = patch["workspaces"]["updated"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["summary"]["codeStatus"], "draft");
    assert!(!patch.to_string().contains("secret"));
    let mut second = events(&f).await;
    assert!(
        frame(&mut second, "snapshot")
            .await
            .to_string()
            .contains("draft")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
