use super::*;

#[test]
fn shell_wrappers_and_arbitrary_arguments_stay_out_of_command_labels() {
    for (command, label) in [
        (
            r#""C:\Program Files\PowerShell\pwsh.exe" -Command "npm run build""#,
            "npm run build",
        ),
        ("/bin/bash -lc 'git status --short'", "git status --short"),
        ("echo private", "echo …"),
        ("cargo test -p private", "cargo test -p …"),
    ] {
        let tool = json!({"name":"Command","input":{"command":command}});
        let saved = tool_history::compact(&tool);
        assert_eq!(api::tool("job", &saved)["commandLabel"], label, "{command}");
        assert!(!saved.to_string().contains("private"));
    }
}

#[tokio::test]
async fn history_joins_only_root_calls_and_recovers_complete_old_patches() {
    let f = Fixture::new().await;
    let path = f.new_chat("history").await;
    let chat = path.split('/').next_back().unwrap();
    let job: String = sqlx::query_scalar("SELECT id FROM jobs WHERE chat=?")
        .bind(chat)
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    let mut snapshot = json!({"tools":[
        {"id":"a","name":"Command","state":"failed","input":{"command":"npm test"},"command":{"exitCode":1},"output":"secret"},
        {"id":"b","name":"FileChange","state":"completed","input":{"changes":[
            {"path":"src/lib.rs","kind":"add","diff":"secret\nline\n"}]}},
        {"id":"c","name":"Command","state":"completed","input":{"command":"npm test"}},
        {"id":"d","name":"FileChange","state":"completed","output":"{\"path\":\"secret\",\"kind\":\"add\",\"diff\":\"a\"}","truncated":true},
        {"id":"e","name":"FileChange","state":"failed","input":{"changes":[{"path":"secret","kind":"add","diff":"text"}]}},
        {"id":"f","name":"FileChange","state":"completed","output":"clipped","truncated":true,
         "fileChanges":{"fileCount":1,"partial":false,"lines":{"additions":8000,"deletions":1},
            "files":[{"path":"large.rs","kind":"update","lines":{"additions":8000,"deletions":1},"diff":"secret"}]}},
        {"id":"g","name":"Command","state":"completed","input":{"command":"echo secret"}},
        {"id":"b","name":"FileChange","state":"completed","source":{"agentId":"child"},"input":{"changes":[{"path":"secret","kind":"delete","diff":"x"}]}}
    ]});
    let mut db = f.app.db.acquire().await.unwrap();
    diagnostics::observe(&mut db, &job, &snapshot)
        .await
        .unwrap();
    drop(db);
    for tool in snapshot["tools"].as_array_mut().unwrap() {
        *tool = tool_history::compact(tool);
    }
    // Simulate a pre-upgrade compact snapshot.
    snapshot["tools"][1]
        .as_object_mut()
        .unwrap()
        .remove("fileChanges");
    snapshot["tools"][0]
        .as_object_mut()
        .unwrap()
        .remove("commandLabel");
    sqlx::query("UPDATE jobs SET state='succeeded',snapshot=? WHERE id=?")
        .bind(snapshot.to_string())
        .bind(&job)
        .execute(&f.app.db)
        .await
        .unwrap();
    let history = f.get(&path, "owner", StatusCode::OK).await;
    let rows = &history["messages"];
    assert_eq!(rows[1]["commandLabel"], "npm test");
    assert_eq!(rows[1]["retryId"], rows[3]["id"]);
    assert_eq!(rows[2]["fileChanges"]["lines"]["additions"], 2);
    assert_eq!(rows[2]["fileChanges"]["files"][0]["path"], "src/lib.rs");
    assert!(rows[4]["fileChanges"].is_null());
    assert!(rows[5]["fileChanges"].is_null());
    assert_eq!(rows[6]["fileChanges"]["lines"]["additions"], 8000);
    assert!(!history.to_string().contains("secret"));
    let detail = format!("{path}/diagnostics/{}", rows[2]["diagnosticId"]);
    f.get(&detail, "other", StatusCode::NOT_FOUND).await;
    let full = f.get(&detail, "owner", StatusCode::OK).await;
    assert!(full["arguments"].as_str().unwrap().contains("secret"));
    sqlx::query("UPDATE diagnostic_runs SET cleared=1 WHERE job=?")
        .bind(&job)
        .execute(&f.app.db)
        .await
        .unwrap();
    let cleared = f.get(&path, "owner", StatusCode::OK).await;
    assert!(cleared["messages"][2]["fileChanges"].is_null());
    assert_eq!(
        cleared["messages"][6]["fileChanges"]["lines"]["additions"],
        8000
    );
}

#[tokio::test]
async fn diagnostics_are_lazy_owner_scoped_and_follow_chat_deletion() {
    let f = Fixture::new().await;
    let path = f.new_chat("hello").await;
    let chat = path.split('/').next_back().unwrap();
    let job: String = sqlx::query_scalar("SELECT id FROM jobs WHERE chat=?")
        .bind(chat)
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    let mut snap = json!({"tools":[{"id":"a","name":"read","state":"running","input":{"path":"private.txt"}}]});
    let mut db = f.app.db.acquire().await.unwrap();
    diagnostics::observe(&mut db, &job, &snap).await.unwrap();
    snap["tools"][0]["state"] = json!("failed");
    snap["tools"][0]["command"] = json!({"summary":"private error","durationMs":132,"exitCode":2});
    diagnostics::observe(&mut db, &job, &snap).await.unwrap();
    // A sliding provider window must not erase the earlier tool.
    let next = json!({"tools":[{"id":"b","name":"read","source":{"agentId":"child"},
        "state":"completed","input":{"path":"private.txt"},"output":"в".repeat(20000)},
        {"id":"c","name":"read","state":"completed","input":{"truncated":true}}],
        "coverage":{"tools":"truncated"}});
    for _ in 0..2 {
        diagnostics::observe(&mut db, &job, &next).await.unwrap();
    }
    drop(db);
    sqlx::query("UPDATE jobs SET state='succeeded',snapshot=? WHERE id=?")
        .bind(json!({"result":{"text":"answer"},"messages":[{"role":"assistant","text":"answer"}],
             "coverage":{"tools":"truncated"},"latestContext":{"usage":{"usedTokens":200,"maxTokens":800,"estimated":true}}}).to_string())
        .bind(&job).execute(&f.app.db).await.unwrap();
    let history = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(history["metrics"]["used"], 200);
    assert!(!history.to_string().contains("private"));
    let route = format!("{path}/diagnostics");
    let report = f.get(&route, "owner", StatusCode::OK).await;
    assert!(!report.to_string().contains("private"));
    let turn = &report["turns"][0];
    assert_eq!(turn["output"], 6);
    assert!(turn["inputTokens"].is_null() && turn["outputTokens"].is_null());
    assert_eq!(turn["partial"], true);
    let calls = turn["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0]["duration"], 132);
    assert_eq!(calls[0]["signature"], calls[1]["signature"]);
    assert_eq!(calls[1]["child"], true);
    assert_eq!(calls[1]["output"], 40000);
    assert_eq!(calls[1]["outputStored"], 8192);
    assert_eq!(calls[1]["outputTokens"], 10000);
    assert_eq!(calls[1]["outputSource"], "estimated");
    assert_eq!(calls[1]["truncated"], true);
    assert!(calls[2]["signature"].is_null());
    let detail = format!("{route}/{}", calls[0]["id"]);
    let payload = f.get(&detail, "owner", StatusCode::OK).await;
    assert_eq!(payload["output"], "private error");
    assert_eq!(payload["exitCode"], 2);
    for url in [&route, &detail, &format!("{path}/usage")] {
        f.get(url, "other", StatusCode::NOT_FOUND).await;
    }
    let area = id();
    sqlx::query("INSERT INTO areas(id,owner,title,updated) VALUES(?,'alice','Area','now')")
        .bind(&area)
        .execute(&f.app.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO area_chats(area,chat) VALUES(?,?)")
        .bind(&area)
        .bind(chat)
        .execute(&f.app.db)
        .await
        .unwrap();
    let url = format!("/api/workspaces/{area}/diagnostics");
    f.get(&url, "other", StatusCode::NOT_FOUND).await;
    let stats = f.get(&url, "owner", StatusCode::OK).await;
    assert_eq!(stats["chats"][0]["calls"], 3);
    assert_eq!(stats["chats"][0]["errors"], 1);
    sqlx::query("DELETE FROM chats WHERE id=?")
        .bind(chat)
        .execute(&f.app.db)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diagnostic_calls")
            .fetch_one(&f.app.db)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn diagnostics_page_older_compact_snapshots_without_fabricating_payloads() {
    let f = Fixture::new().await;
    let path = f.new_chat("original").await;
    let chat = path.split('/').next_back().unwrap();
    let route = format!("{path}/diagnostics");
    let snapshot =
        json!({"tools":[{"name":"old","durationMs":109,"state":"completed"}]}).to_string();
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<101)
        INSERT INTO jobs(id,chat,selection,text,context,state,reason,snapshot)
        SELECT 'old-'||i,?,'{}','hello','none','succeeded','',? FROM n",
    )
    .bind(chat)
    .bind(snapshot)
    .execute(&f.app.db)
    .await
    .unwrap();
    let page = f.get(&route, "owner", StatusCode::OK).await;
    assert_eq!(page["turns"].as_array().unwrap().len(), 100);
    assert_eq!(page["more"], true);
    assert_eq!(page["turns"][0]["id"], "old-2");
    let page = f
        .get(&format!("{route}?before=old-2"), "owner", StatusCode::OK)
        .await;
    assert_eq!(page["turns"].as_array().unwrap().len(), 1);
    assert_eq!(page["turns"][0]["calls"][0]["legacy"], true);
    assert_eq!(page["more"], false);
}

#[tokio::test]
async fn diagnostics_quota_requires_a_current_authorized_connection() {
    let mut f = Fixture::new().await;
    let path = f.new_chat("hello").await;
    let chat = path.split('/').next_back().unwrap();
    let called = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = called.clone();
    let provider = serve_local(Router::new()
        .route("/connections", get(async || Json(json!({"connections":[
            {"id":"local","revision":"2","ready":true,"capabilities":["connections.usage"]}
        ]}))))
        .route("/connections/local/usage",get(async move |headers:HeaderMap| {
            assert_eq!(headers[header::AUTHORIZATION],"Bearer operation");
            assert!(!headers.contains_key("x-hosty-user-token"));
            count.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
            Json(json!({"available":true,"data":{"rows":[{"unit":"percent","label":"Daily","remaining":56}]}}))
        }))).await;
    let origin = serve_local(core_routes(provider)).await;
    f.app.core = Arc::new(hosty_app::Client::new(&origin, APP_ID, "service").unwrap());
    f.app.bridge = bridge::Bridge::new(&origin, "service").unwrap();
    f.api = router(f.app.clone(), f._dir.path().join("dist"));
    for revision in ["1", "2"] {
        let binding =
            json!({"provider":provider_ref(),"connection":{"id":"local","revision":revision}});
        sqlx::query("UPDATE chats SET binding=? WHERE id=?")
            .bind(binding.to_string())
            .bind(chat)
            .execute(&f.app.db)
            .await
            .unwrap();
        let usage = f
            .get(&format!("{path}/usage"), "owner", StatusCode::OK)
            .await;
        if revision == "1" {
            assert_eq!(usage["rows"], json!([]));
        } else {
            assert_eq!(usage["rows"][0]["remaining"].as_f64(), Some(56.));
        }
    }
    assert_eq!(called.load(std::sync::atomic::Ordering::SeqCst), 1);
}
