use super::*;

pub(super) fn unsent(session: &str, run: &str) -> Json<Value> {
    let mut snap = snapshot(session, run, "cancelled").0;
    snap["state"] = json!("failed");
    snap["result"] = json!({"status":"failed","error":{"code":"startup_timeout",
        "stage":"workspace.lease","retryable":true,"delivery":"not_sent","message":"private error"}});
    Json(snap)
}

pub(super) async fn upload(
    Param((file, index)): Param<(String, usize)>,
    Json(chunk): Json<Value>,
) -> Json<Value> {
    assert_eq!(index, 0);
    assert_eq!(chunk["data"], "YWJj");
    Json(
        json!({"attachment":{"id":file,"name":chunk["name"],"owner":provider_ref(),
        "mediaType":chunk["mediaType"],"sizeBytes":chunk["sizeBytes"],"digest":chunk["digest"]}}),
    )
}

#[tokio::test]
async fn retry_uses_original_inputs_once_and_keeps_each_run_separate() {
    let f = Fixture::new().await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let path = f.new_chat("opening").await;
    f.finished(&path, 1).await;
    let uploaded = f
        .send(
            Request::post("/api/inputs/files?name=plan.txt")
                .header(header::AUTHORIZATION, "Bearer owner")
                .header("X-Harness-Request", "1")
                .header(header::CONTENT_TYPE, "text/plain")
                .body(Body::from("abc"))
                .unwrap(),
            StatusCode::OK,
        )
        .await;
    f.log.lock().await.scenario = Scenario::Unsent;
    // A resumed turn ignores a transfer selection. A retry in the same
    // session must not unexpectedly expose the full conversation.
    let body = json!({"requestId":id(),"text":"Review the plan","context":"all",
        "appIds":["shell"],"fileIds":[uploaded["id"]]});
    let messages = format!("{path}/messages");
    f.post(&messages, "owner", &body, StatusCode::OK).await;
    let failed = f.wait_for(&path, |v| v["chat"]["status"] == "error").await;
    assert!(failed["chat"]["error"].is_null());
    let prompt = &failed["messages"][2];
    assert_eq!(prompt["retryable"], true);
    assert_eq!(
        prompt["failureReason"],
        "Не удалось получить доступ к рабочей копии. Истекло время ожидания."
    );
    assert!(!failed.to_string().contains("private error"));
    let action = format!("{messages}/{}/retry", prompt["id"].as_str().unwrap());
    let request = json!({"requestId":id()});
    f.post(&action, "other", &request, StatusCode::NOT_FOUND)
        .await;
    f.post(
        &action,
        "owner",
        &json!({"requestId":id(),"text":"different"}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    f.post(
        &action,
        "owner",
        &json!({"requestId":body["requestId"]}),
        StatusCode::CONFLICT,
    )
    .await;

    // Two tabs may both click before either sees a refresh. One new job is
    // enqueued and its original request remains idempotent after completion.
    let (a, b) = tokio::join!(
        f.post(&action, "owner", &request, StatusCode::OK),
        f.post(&action, "owner", &request, StatusCode::OK),
    );
    assert_eq!(a, b);
    let next = f
        .wait_for(&path, |v| v["messages"][3]["retryable"] == true)
        .await;
    assert_eq!(next["messages"][2]["retryable"], false);
    f.post(
        &action,
        "owner",
        &json!({"requestId":id()}),
        StatusCode::CONFLICT,
    )
    .await;
    f.log.lock().await.scenario = Scenario::Complete;
    let second = format!(
        "{messages}/{}/retry",
        next["messages"][3]["id"].as_str().unwrap()
    );
    f.post(&second, "owner", &json!({"requestId":id()}), StatusCode::OK)
        .await;
    let result = f
        .wait_for(&path, |v| {
            v["chat"]["status"] == "idle" && v["messages"][5]["role"] == "assistant"
        })
        .await;
    assert_eq!(f.post(&action, "owner", &request, StatusCode::OK).await, a);
    for i in [2, 3, 4] {
        let prompt = &result["messages"][i];
        assert_eq!(prompt["text"], body["text"]);
        assert_eq!(prompt["appIds"], body["appIds"]);
        assert_eq!(prompt["files"][0], uploaded);
        assert_ne!(prompt["retryable"], true);
    }
    {
        let log = f.log.lock().await;
        assert_eq!(log.sessions.len(), 1);
        assert_eq!(log.turns.len(), 4);
        for (run, command) in &log.turns[2..] {
            assert_ne!(run, &log.turns[1].0);
            let original = &log.turns[1].1;
            assert_eq!(command["continuation"], "resume");
            assert_eq!(command["input"], original["input"]);
            assert_eq!(command["selection"], original["selection"]);
            assert_eq!(command["context"], original["context"]);
        }
    }
    let count = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM input_files")
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    assert_eq!(count, 1);
    f.shutdown(worker).await;
}

#[tokio::test]
async fn retry_rejects_profile_skill_changes_before_starting_a_new_session() {
    let f = Fixture::new().await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let catalog = f.get("/api/connections", "owner", StatusCode::OK).await;
    let mut profile = json!({"name":"reviewer","connectionId":catalog["connections"][0]["id"],
        "model":"model","effort":"high","instructions":"Review"});
    let created = f
        .post("/api/profiles", "owner", &profile, StatusCode::OK)
        .await;
    let opening = json!({"requestId":id(),"connectionId":profile["connectionId"],"model":"model",
        "effort":"high","profileId":created["id"],"text":"Propose a plan"});
    let chat = f
        .post("/api/chats", "owner", &opening, StatusCode::OK)
        .await;
    let path = format!("/api/chats/{}", chat["id"].as_str().unwrap());
    f.finished(&path, 1).await;

    f.log.lock().await.scenario = Scenario::Unsent;
    let messages = format!("{path}/messages");
    f.post(
        &messages,
        "owner",
        &json!({"requestId":id(),"text":"Implement that plan"}),
        StatusCode::OK,
    )
    .await;
    let failed = f
        .wait_for(&path, |v| v["messages"][2]["retryable"] == true)
        .await;
    let job = failed["messages"][2]["id"].as_str().unwrap();

    profile["skillIds"] = json!(["a".repeat(64)]);
    f.send(
        Request::put(format!("/api/profiles/{}", created["id"].as_str().unwrap()))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, "Bearer owner")
            .header("X-Harness-Request", "1")
            .body(Body::from(profile.to_string()))
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    f.log.lock().await.scenario = Scenario::Complete;
    f.post(
        &format!("{messages}/{job}/retry"),
        "owner",
        &json!({"requestId":id()}),
        StatusCode::OK,
    )
    .await;
    let result = f
        .wait_for(&path, |v| {
            v["chat"]["status"] == "error" || v["chat"]["status"] == "idle"
        })
        .await;
    assert_eq!(result["chat"]["paused"], true);
    assert_eq!(
        result["chat"]["error"],
        "Навыки профиля изменились. Проверьте профиль и отправьте сообщение заново."
    );
    {
        let log = f.log.lock().await;
        assert_eq!(log.sessions.len(), 1);
        assert_eq!(log.turns.len(), 2);
        assert_eq!(log.turns[1].1["continuation"], "resume");
    }
    f.shutdown(worker).await;
}

#[tokio::test]
async fn rejects_uncertain_interrupted_or_superseded_retries() {
    let f = Fixture::new().await;
    f.log.lock().await.scenario = Scenario::Unsent;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let path = f.new_chat("run once").await;
    let failed = f
        .wait_for(&path, |v| v["messages"][0]["retryable"] == true)
        .await;
    worker.abort();
    let _ = worker.await;
    let job = failed["messages"][0]["id"].as_str().unwrap();
    let action = format!("{path}/messages/{job}/retry");
    let original = sqlx::query_scalar::<_, String>("SELECT snapshot FROM jobs WHERE id=?")
        .bind(job)
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    for (field, invalid) in [
        ("/result/error/delivery", json!("unknown")),
        ("/result/error/retryable", json!(false)),
        ("/effects/unresolvedCallIds", json!(["tool"])),
        ("/effects", Value::Null),
        ("/effects/certainty", json!("unknown")),
        ("/stopConfirmed", json!(false)),
        ("/writerScopeClosed", json!(false)),
        ("/freshness", json!("last_known")),
        ("/tools", json!([{"id":"already-started"}])),
        ("/phase", json!("interrupted")),
        ("/deliveryOutcome", json!("unknown")),
    ] {
        let mut value = read_json(&original).unwrap();
        if field == "/deliveryOutcome" {
            value["deliveryOutcome"] = invalid;
        } else {
            *value.pointer_mut(field).unwrap() = invalid;
        }
        sqlx::query("UPDATE jobs SET snapshot=? WHERE id=?")
            .bind(value.to_string())
            .bind(job)
            .execute(&f.app.db)
            .await
            .unwrap();
        let history = f.get(&path, "owner", StatusCode::OK).await;
        assert_ne!(history["messages"][0]["retryable"], true, "{field}");
        f.post(
            &action,
            "owner",
            &json!({"requestId":id()}),
            StatusCode::CONFLICT,
        )
        .await;
    }
    sqlx::query("UPDATE jobs SET snapshot=? WHERE id=?")
        .bind(original)
        .bind(job)
        .execute(&f.app.db)
        .await
        .unwrap();
    f.post(
        &format!("{path}/messages"),
        "owner",
        &json!({"requestId":id(),"text":"Next"}),
        StatusCode::OK,
    )
    .await;
    f.post(
        &action,
        "owner",
        &json!({"requestId":id()}),
        StatusCode::CONFLICT,
    )
    .await;
    let pending = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(pending["queue"].as_array().unwrap().len(), 1);
    assert_eq!(pending["queue"][0]["text"], "Next");
    f.app.db.close().await;
}

#[tokio::test]
async fn automatic_stop_keeps_queued_work_paused_until_explicit_resume() {
    let f = Fixture::new().await;
    f.log.lock().await.scenario = Scenario::AutomaticStop;
    let path = f.new_chat("Do this once").await;
    let messages = format!("{path}/messages");
    f.post(
        &messages,
        "owner",
        &json!({"requestId":id(),"text":"Next"}),
        StatusCode::OK,
    )
    .await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let stopped = f
        .wait_for(&path, |v| v["chat"]["status"] == "interrupted")
        .await;
    assert_eq!(
        stopped["automaticStop"],
        json!({"reason":"Не удалось проверить доступ агента в Core.","canContinue":true})
    );
    assert!(!stopped.to_string().contains("private details"));
    assert_ne!(stopped["messages"][0]["retryable"], true);
    assert_eq!(stopped["queue"][0]["text"], "Next");

    f.log.lock().await.scenario = Scenario::Complete;
    f.post(
        &messages,
        "owner",
        &json!({"requestId":id(),"text":"Last"}),
        StatusCode::OK,
    )
    .await;
    let held = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(held["chat"]["paused"], true);
    assert_eq!(held["queue"].as_array().unwrap().len(), 2);
    assert_eq!(f.log.lock().await.turns.len(), 1);
    f.post(
        &format!("{path}/resume"),
        "owner",
        &json!({}),
        StatusCode::OK,
    )
    .await;
    let done = f.wait_for(&path, |v| v["chat"]["status"] == "idle").await;
    assert!(done["automaticStop"].is_null());
    {
        let log = f.log.lock().await;
        assert_eq!(log.turns.len(), 3);
        assert_eq!(log.turns[1].1["input"]["text"], "Next");
        assert_eq!(log.turns[2].1["input"]["text"], "Last");
    }
    f.shutdown(worker).await;
}

#[tokio::test]
async fn automatic_stop_never_retries_or_offers_to_continue_uncertain_work() {
    let f = Fixture::new().await;
    let path = f.new_chat("Original").await;
    let job = f.get(&path, "owner", StatusCode::OK).await["queue"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    sqlx::query("UPDATE chats SET paused=1,problem=?")
        .bind("Провайдер завершил запуск с ошибкой")
        .execute(&f.app.db)
        .await
        .unwrap();
    // Even a conflicting not_sent flag must not make these codes retryable.
    let mut s = unsent("s", &job).0;
    for code in [
        "agent_access_revoked",
        "agent_workspace_access_revoked",
        "agent_workspace_unavailable",
    ] {
        s["result"]["error"]["code"] = json!(code);
        sqlx::query("UPDATE jobs SET state='failed',snapshot=? WHERE id=?")
            .bind(s.to_string())
            .bind(&job)
            .execute(&f.app.db)
            .await
            .unwrap();
        let stopped = f.get(&path, "owner", StatusCode::OK).await;
        assert_eq!(stopped["automaticStop"]["canContinue"], false);
        assert!(stopped["chat"]["error"].is_null());
        assert!(!stopped.to_string().contains("private error"));
        assert_ne!(stopped["messages"][0]["retryable"], true);
        f.post(
            &format!("{path}/messages/{job}/retry"),
            "owner",
            &json!({"requestId":id()}),
            StatusCode::CONFLICT,
        )
        .await;
    }

    s["result"]["error"]["delivery"] = Value::Null;
    for (messages, tools, expected) in [
        (json!([]), json!([]), false),
        (json!([{"role":"user","text":"Original"}]), json!([]), false),
        (json!([{"role":"assistant","text":"  "}]), json!([]), false),
        (json!([]), json!([{"id":"call","name":"read"}]), true),
        (
            json!([{"role":"assistant","text":"Checking"}]),
            json!([]),
            true,
        ),
    ] {
        s["messages"] = messages;
        s["tools"] = tools;
        sqlx::query("UPDATE jobs SET snapshot=? WHERE id=?")
            .bind(s.to_string())
            .bind(&job)
            .execute(&f.app.db)
            .await
            .unwrap();
        let history = f.get(&path, "owner", StatusCode::OK).await;
        assert_eq!(history["automaticStop"]["canContinue"], expected);
    }
    for (field, invalid) in [
        ("/result/error/delivery", json!("not_sent")),
        ("/result/error/delivery", json!("unknown")),
        ("/deliveryOutcome", json!("not_sent")),
        ("/writerScopeClosed", json!(false)),
        ("/effects/unresolvedCallIds", json!(["pending"])),
        ("/effects/certainty", json!("unknown")),
        ("/deliveryOutcome", json!("unknown")),
        ("/stopConfirmed", json!(false)),
        ("/freshness", json!("last_known")),
        ("/phase", json!("interrupted")),
        ("/result/error/code", json!("unknown_code")),
    ] {
        let mut changed = s.clone();
        changed["deliveryOutcome"] = Value::Null;
        *changed.pointer_mut(field).unwrap() = invalid;
        sqlx::query("UPDATE jobs SET snapshot=? WHERE id=?")
            .bind(changed.to_string())
            .bind(&job)
            .execute(&f.app.db)
            .await
            .unwrap();
        let history = f.get(&path, "owner", StatusCode::OK).await;
        assert_ne!(history["automaticStop"]["canContinue"], true, "{field}");
    }
    f.app.db.close().await;
}

#[test]
fn explains_core_failure_without_forwarding_private_details() {
    let mut s = unsent("s", "r").0;
    let error = &mut s["result"]["error"];
    error["code"] = json!("core_rejected");
    error["httpStatus"] = json!(503);
    error["attempts"] = json!(3);
    assert_eq!(
        api::retry::reason(&s).unwrap(),
        "Не удалось получить доступ к рабочей копии. Core отклонил запрос. Код HTTP 503. Сделано три попытки."
    );
}

#[test]
fn unknown_tool_is_named_only_by_its_matching_id() {
    let mut s = unsent("s", "r").0;
    s["effects"]["unresolvedCallIds"] = json!(["pending"]);
    s["tools"] =
        json!([{"id":"other","name":"wrong"},{"id":"pending","name":"mcp_abc__prepare_workspace"}]);
    let problem = api::retry::problem(&s);
    assert!(problem.contains("«prepare_workspace»"));
    assert!(!problem.contains("mcp_abc"));
    assert!(!problem.contains("wrong"));
}
