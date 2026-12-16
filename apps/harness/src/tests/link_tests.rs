use super::*;

#[tokio::test]
async fn navigation_scopes_search_decisions_and_run_authors() {
    let f = Fixture::new().await;
    let path = f.new_chat("Проверь лимиты").await;
    let chat = f.get(&path, "owner", StatusCode::OK).await;
    let job = chat["queue"][0]["id"].as_str().unwrap();
    let snapshot = json!({
        "generation":"native-2",
        "messages":[{"id":"a","role":"assistant","text":"Сводка с Ёлкой"}],
        "tools":[{"id":"private", "name":"only_tool", "input":{"secret":"not searchable"}}],
        "pending":[{"id":"confirm","revision":"123","kind":"approval","delivery":"continue_run"}]
    });
    sqlx::query("UPDATE jobs SET state='running',binding=?,pending=1,snapshot=? WHERE id=?")
        .bind(json!({"provider":{"appId":"demo.app"},"hidden":"not searchable"}).to_string())
        .bind(snapshot.to_string())
        .bind(job)
        .execute(&f.app.db)
        .await
        .unwrap();
    let data = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(data["authors"][job]["appId"], "demo.app");
    let inbox = f.get("/api/attention", "owner", StatusCode::OK).await;
    assert_eq!(inbox["items"][0]["decision"], data["pending"][0]);
    assert_eq!(inbox["items"][0]["decision"]["runId"], job);
    assert_eq!(
        f.get("/api/attention", "other", StatusCode::OK).await["items"],
        json!([])
    );
    for (actor, query, expected) in [
        ("owner", "ёлкой", Some("Сводка с Ёлкой")),
        ("owner", "ЛИМИТЫ", Some("Проверь лимиты")),
        ("other", "Сводка", None),
        ("owner", "only_tool", None),
        ("owner", "not searchable", None),
    ] {
        let hits = f
            .post(
                "/api/search",
                actor,
                &json!({"query":query}),
                StatusCode::OK,
            )
            .await;
        assert_eq!(hits["hits"][0]["excerpt"].as_str(), expected);
    }
    let mut stale = snapshot;
    stale["freshness"] = json!("last_known");
    sqlx::query("UPDATE jobs SET snapshot=? WHERE id=?")
        .bind(stale.to_string())
        .bind(job)
        .execute(&f.app.db)
        .await
        .unwrap();
    let interrupted = f.get("/api/attention", "owner", StatusCode::OK).await;
    assert_eq!(interrupted["items"][0]["interrupted"], true);
    assert!(interrupted["items"][0]["decision"].is_null());
    f.post(
        &format!("{path}/respond"),
        "owner",
        &json!({
            "requestId":id(), "decisionId":"confirm","decisionRevision":"123","runId":job,
            "generation":"native-2","response":{"kind":"approval","decision":"allow"}
        }),
        StatusCode::CONFLICT,
    )
    .await;
    sqlx::query("UPDATE jobs SET state='stopping' WHERE id=?")
        .bind(job)
        .execute(&f.app.db)
        .await
        .unwrap();
    assert_eq!(
        f.get("/api/attention", "owner", StatusCode::OK).await["items"],
        json!([])
    );
    assert_eq!(
        f.get(&path, "owner", StatusCode::OK).await["chat"]["pendingCount"],
        0
    );
    f.app.db.close().await;
}

#[tokio::test]
async fn legacy_result_pin_follows_final_message_and_old_quote_still_resolves() {
    let f = Fixture::new().await;
    let path = f.new_chat("Plan this").await;
    let chat = f.get(&path, "owner", StatusCode::OK).await;
    let job = chat["queue"][0]["id"].as_str().unwrap();
    let old = format!("{job}:result");
    let snapshot = json!({
        "messages":[{"id":"a","role":"assistant","text":"First"},
                    {"id":"b","role":"assistant","text":"Last"}],
        "result":{"messageId":"b","text":"First\n\nLast"}
    });
    sqlx::query("UPDATE jobs SET state='succeeded',snapshot=? WHERE id=?")
        .bind(snapshot.to_string())
        .bind(job)
        .execute(&f.app.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO message_pins(job,message) VALUES(?,?)")
        .bind(job)
        .bind(&old)
        .execute(&f.app.db)
        .await
        .unwrap();
    let history = f.get(&path, "owner", StatusCode::OK).await;
    let messages = history["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    assert!(messages[1]["pinned"].is_null());
    assert_eq!(messages[2]["text"], "Last");
    assert_eq!(messages[2]["pinned"], true);
    f.post(
        &format!("{path}/pin"),
        "owner",
        &json!({"messageId":messages[2]["id"],"pinned":false}),
        StatusCode::OK,
    )
    .await;
    let unpinned = f.get(&path, "owner", StatusCode::OK).await;
    assert!(unpinned["messages"][2]["pinned"].is_null());
    let body = json!({"requestId":id(),"messageId":old,
        "connectionId":chat["chat"]["connectionId"],"model":"model","effort":"high",
        "prompt":"Explain", "quote":"First\n\nLast"});
    f.post(&format!("{path}/consult"), "owner", &body, StatusCode::OK)
        .await;
    f.app.db.close().await;
}

#[tokio::test]
async fn pins_and_consultations_are_private_and_children_receive_only_the_selected_text() {
    let f = Fixture::new().await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let path = f.new_chat("Private parent context").await;
    let id_parent = path.trim_start_matches("/api/chats/");
    let messages = f.finished(&path, 1).await;
    let message = &messages[1]["id"];
    let pin = format!("{path}/pin");
    let mark = json!({"messageId":message,"pinned":true});
    f.post(&pin, "other", &mark, StatusCode::NOT_FOUND).await;
    for _ in 0..2 {
        f.post(&pin, "owner", &mark, StatusCode::OK).await;
    }
    let history = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(history["messages"][1]["pinned"], true);

    // A profile available for manual use only can still be selected here.
    let connection = &history["chat"]["connectionId"];
    let profile = f
        .post(
            "/api/profiles",
            "owner",
            &json!({
                "name":"Manual", "model":"model","connectionId":connection,"effort":"high",
                "instructions":"","skillIds":[],"mcpLaunch":false
            }),
            StatusCode::OK,
        )
        .await;
    let consult = format!("{path}/consult");
    let request = json!({
        "requestId":id(),"messageId":message,"model":"model","effort":"high",
        "connectionId":connection,"profileId":profile["id"],"quote":"Answer",
        "prompt":"What could go wrong?", "context":"all", "fileIds":["not-a-file"]
    });
    f.post(&consult, "other", &request, StatusCode::NOT_FOUND)
        .await;
    let mut stale = request.clone();
    stale["quote"] = json!("Not the source");
    f.post(&consult, "owner", &stale, StatusCode::CONFLICT)
        .await;
    let created = f.post(&consult, "owner", &request, StatusCode::OK).await;
    let retry = f.post(&consult, "owner", &request, StatusCode::OK).await;
    assert_eq!(created["id"], retry["id"]);
    let child = format!("/api/chats/{}", created["id"].as_str().unwrap());
    assert_ne!(child, path);
    let response = f.finished(&child, 1).await;
    assert_eq!(
        response[0]["text"],
        "What could go wrong?\n\nЦитата для обсуждения\n> Answer"
    );
    {
        let log = f.log.lock().await;
        assert_eq!(log.sessions.len(), 2);
        assert_ne!(log.sessions[0], log.sessions[1]);
        assert_eq!(log.turns.len(), 2);
        assert!(
            !log.turns[1]
                .1
                .to_string()
                .contains("Private parent context")
        );
    }
    let linked = f.get(&child, "owner", StatusCode::OK).await;
    assert_eq!(linked["chat"]["parentId"], id_parent);
    assert_eq!(linked["chat"]["linkKind"], "consult");
    assert!(linked["chat"]["workspaceId"].is_null());
    assert_eq!(linked["links"][0]["parent"], true);
    assert_eq!(linked["links"][0]["id"], id_parent);
    f.post(
        &format!("{child}/pin"),
        "owner",
        &mark,
        StatusCode::NOT_FOUND,
    )
    .await;
    f.get(&child, "other", StatusCode::NOT_FOUND).await;
    let original = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(original["links"].as_array().unwrap().len(), 1);
    assert_eq!(original["links"][0]["id"], created["id"]);
    assert_eq!(original["links"][0]["parent"], false);
    assert_eq!(original["messages"], history["messages"]);
    f.post(
        &pin,
        "owner",
        &json!({"messageId":message,"pinned":false}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        f.get(&path, "owner", StatusCode::OK).await["messages"],
        messages
    );
    f.post(&pin, "owner", &mark, StatusCode::OK).await;
    let delete = Request::delete(path.as_str())
        .header(header::AUTHORIZATION, "Bearer owner")
        .header("X-Harness-Request", "1")
        .body(Body::empty())
        .unwrap();
    f.send(delete, StatusCode::OK).await;
    assert_eq!(
        f.get(&child, "owner", StatusCode::OK).await["links"],
        json!([])
    );
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM message_pins")
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    assert_eq!(count, 0);
    f.shutdown(worker).await;
}

#[tokio::test]
async fn consultation_checks_current_workspace_and_only_accepts_visible_messages() {
    let f = Fixture::new().await;
    let path = f.new_chat("Check this plan").await;
    let source = f.get(&path, "owner", StatusCode::OK).await;
    let job = &source["queue"][0]["id"];
    let target = &source["chat"]["connectionId"];
    let consult = format!("{path}/consult");
    let mut body = json!({"requestId":id(), "messageId":job, "connectionId":target,
        "model":"model","effort":"high","prompt":"Review", "quote":"this plan"});
    f.post(&consult, "owner", &body, StatusCode::NOT_FOUND)
        .await;
    let snapshot = json!({
        "tools":[{"id":"one","name":"read"}],
        "messages":[{"id":"one","role":"system","text":"this plan"}]
    });
    sqlx::query("UPDATE jobs SET state='succeeded',snapshot=? WHERE id=?")
        .bind(snapshot.to_string())
        .bind(job.as_str().unwrap())
        .execute(&f.app.db)
        .await
        .unwrap();
    let history = f.get(&path, "owner", StatusCode::OK).await;
    for m in &history["messages"].as_array().unwrap()[1..] {
        let mut hidden = body.clone();
        hidden["messageId"] = m["id"].clone();
        f.post(&consult, "owner", &hidden, StatusCode::NOT_FOUND)
            .await;
    }
    let area = f
        .post(
            "/api/workspaces",
            "owner",
            &json!({"title":"Build","chatId":source["chat"]["id"]}),
            StatusCode::OK,
        )
        .await;
    f.post(&consult, "owner", &body, StatusCode::CONFLICT).await;
    body["workspaceId"] = area["id"].clone();
    let reply = f.post(&consult, "owner", &body, StatusCode::OK).await;
    let child = f
        .get(
            &format!("/api/chats/{}", reply["id"].as_str().unwrap()),
            "owner",
            StatusCode::OK,
        )
        .await;
    assert_eq!(child["chat"]["workspaceId"], area["id"]);
    assert_eq!(
        child["queue"][0]["text"],
        "Review\n\nЦитата для обсуждения\n> this plan"
    );
    f.app.db.close().await;
}
