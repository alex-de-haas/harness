use super::*;

const URL: &str = "/api/diagnostics/mcp";

async fn fixture() -> Fixture {
    let extra = Router::new().route(
        "/api/internal/apps/haas.harness/token/introspect",
        post(async |headers: HeaderMap, Json(data): Json<Value>| {
            assert_eq!(headers[header::AUTHORIZATION], "Bearer service");
            assert_eq!(data["purpose"], "mcp");
            let mut answer =
                json!({"active":true,"sub":"alice","role":"host.admin","scopes":["mcp:read"]});
            match data["token"].as_str() {
                Some("catalog") if data.get("tool").is_none() => {}
                Some("allowed") if data["tool"] == "get_usage_statistics" => {}
                Some("other-admin") => answer["sub"] = json!("bob"),
                Some("wrong-scope") => answer["scopes"] = json!(["mcp:invoke"]),
                Some("member") => answer["role"] = json!("host.user"),
                Some("broken") => answer = json!({"active":true}),
                _ => answer = json!({"active":false}),
            }
            Json(answer)
        }),
    );
    Fixture::with_routes(extra).await
}

fn request(args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":"usage","method":"tools/call",
        "params":{"name":"get_usage_statistics","arguments":args}})
}

async fn report(f: &Fixture, args: Value) -> Value {
    let reply = f.post(URL, "allowed", &request(args), StatusCode::OK).await;
    assert_eq!(reply["id"], "usage");
    let result = &reply["result"];
    assert_ne!(result["isError"], true, "unexpected failure {result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn usage_mcp_requires_a_fresh_scoped_admin_for_each_method() {
    let f = fixture().await;
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize"});
    for (token, status) in [
        ("owner", 401),
        ("wrong-scope", 403),
        ("member", 403),
        ("broken", 503),
    ] {
        f.post(URL, token, &init, StatusCode::from_u16(status).unwrap())
            .await;
    }
    let init = f.post(URL, "catalog", &init, StatusCode::OK).await;
    assert_eq!(init["result"]["serverInfo"]["name"], APP_ID);
    let response = f
        .api
        .clone()
        .oneshot(
            Request::post(URL)
                .header(header::AUTHORIZATION, "Bearer catalog")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(!response.headers().contains_key(header::CONTENT_TYPE));
    assert!(to_bytes(response.into_body(), 1).await.unwrap().is_empty());

    let list = f
        .post(
            URL,
            "catalog",
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            StatusCode::OK,
        )
        .await;
    let tool = &list["result"]["tools"][0];
    assert_eq!(tool["name"], "get_usage_statistics");
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    f.post(
        URL,
        "catalog",
        &request(json!({"chatId":"chat"})),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert!(f.app.credentials.lock().await.is_empty());
}

#[tokio::test]
async fn usage_mcp_scopes_and_pages_full_diagnostics_without_payloads() {
    let f = fixture().await;
    let path = f.new_chat("private prompt").await;
    let chat = path.split('/').next_back().unwrap();
    let area = id();
    sqlx::query("INSERT INTO areas(id,owner,title,core_id,updated) VALUES(?,'alice','private title','core-key','now')")
        .bind(&area).execute(&f.app.db).await.unwrap();
    let empty = report(&f, json!({"workspaceId":area})).await;
    assert_eq!(empty["items"], json!([]));
    assert_eq!(empty["totals"]["turns"], 0);
    sqlx::query("INSERT INTO area_chats(area,chat) VALUES(?,?)")
        .bind(&area)
        .bind(chat)
        .execute(&f.app.db)
        .await
        .unwrap();
    let args = json!({"workspaceId":area});
    for input in [args.clone(), json!({"chatId":chat})] {
        let reply = f
            .post(URL, "other-admin", &request(input), StatusCode::OK)
            .await;
        assert_eq!(reply["result"]["isError"], true);
        assert!(!reply.to_string().contains("private"));
    }

    let job: String = sqlx::query_scalar("SELECT id FROM jobs WHERE chat=?")
        .bind(chat)
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    let snap = json!({"result":{"usage":{"inputTokens":120,"outputTokens":5,"cachedInputTokens":80},"text":"private answer"},
        "tools":[{"id":"a","name":"read","state":"completed","input":"private input","output":"private output"},
                 {"id":"b","name":"read","state":"failed","input":"private input","output":"x".repeat(9000)},
                 {"id":"c","name":"write","state":"completed","input":{"truncated":true}}]});
    diagnostics::observe(&mut f.app.db.acquire().await.unwrap(), &job, &snap)
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET state='succeeded',snapshot=? WHERE id=?")
        .bind(snap.to_string())
        .bind(&job)
        .execute(&f.app.db)
        .await
        .unwrap();
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<101)
        INSERT INTO jobs(id,chat,selection,text,context,state,reason,snapshot)
        SELECT 'old-'||i,?,'{}','hello','none','succeeded','',? FROM n",
    )
    .bind(chat)
    .bind(json!({"tools":[{"name":"old","state":"completed"}]}).to_string())
    .execute(&f.app.db)
    .await
    .unwrap();

    let area_stats = report(&f, args).await;
    assert_eq!(
        area_stats,
        report(&f, json!({"workspaceId":"core-key"})).await
    );
    assert_eq!(area_stats["groupBy"], "chat");
    assert_eq!(area_stats["items"][0]["chatId"], chat);
    let totals = &area_stats["totals"];
    assert_eq!(
        totals["model"],
        json!({"inputTokens":322,"outputTokens":5,"totalTokens":327,"estimatedTurns":101,
            "reportedTokens":125,"partialTurns":0,"tokenizedTurns":0,
            "reasoningOutputTokens":null,"turnsWithReasoningData":0,
            "cacheWriteInputTokens":null,"turnsWithWriteData":0,"estimatedTokens":202,"cachedInputTokens":80,"turnsWithCacheData":1})
    );
    assert_eq!(totals["turns"], 102);
    assert_eq!(totals["partialTurns"], 101);
    assert_eq!(totals["unknownSizeCalls"], 102);
    assert_eq!(totals["calls"], 104);
    assert_eq!(totals["errors"], 1);
    assert_eq!(totals["repeats"], 1);
    assert_eq!(totals["truncations"], 2);
    let ui = f
        .get(
            &format!("/api/workspaces/{area}/diagnostics"),
            "owner",
            StatusCode::OK,
        )
        .await;
    assert_eq!(ui["chats"][0]["tokens"], totals["model"]["totalTokens"]);
    let first = report(&f, json!({"chatId":chat,"limit":1})).await;
    assert_eq!(first["groupBy"], "tool");
    assert_eq!(first["items"][0]["tool"], "read");
    assert_eq!(first["items"][0]["resultTokens"], 2254);
    assert_eq!(first["nextOffset"], 1);
    let rest = report(&f, json!({"chatId":chat,"offset":1})).await;
    assert_eq!(rest["totals"], *totals);
    assert_eq!(rest["items"].as_array().unwrap().len(), 2);
    assert!(rest["items"][0]["resultTokens"].is_null());
    assert!(rest["nextOffset"].is_null());
    let turns = report(
        &f,
        json!({"chatId":chat,"groupBy":"turn","fromTurnId":job,"toTurnId":"old-1"}),
    )
    .await;
    assert_eq!(turns["totals"]["turns"], 2);
    assert_eq!(turns["items"][0]["turnId"], job);
    let single = report(&f, json!({"chatId":chat,"turnId":job})).await;
    assert_eq!(single["totals"]["model"]["totalTokens"], 125);
    for result in [area_stats, first, rest, turns, single] {
        assert!(!result.to_string().contains("private"));
    }
    for input in [
        json!({}),
        json!({"chatId":chat,"workspaceId":area}),
        json!({"workspaceId":area,"turnId":job}),
        json!({"chatId":chat,"limit":51}),
        json!({"chatId":chat,"offset":-1}),
        json!({"chatId":chat,"owner":"bob"}),
        json!({"chatId":chat,"turnId":"missing"}),
        json!({"chatId":chat,"fromTurnId":"old-2","toTurnId":job}),
    ] {
        let reply = f
            .post(URL, "allowed", &request(input), StatusCode::OK)
            .await;
        assert_eq!(reply["result"]["isError"], true, "expected failure {reply}");
    }
}

#[tokio::test]
async fn model_report_keeps_partial_receipts_requests_and_owner_boundaries() {
    let f = fixture().await;
    let path = f.new_chat("hello").await;
    let chat = path.split('/').next_back().unwrap();
    let snap = json!({"ref":{"provider":{"appId":"test.provider"}},
        "result":{"usage":{"inputTokens":50,"cachedInputTokens":30,"cacheWriteInputTokens":1,
        "outputTokens":4,"totalTokens":54,"reasoningOutputTokens":2,"costUsd":0.012,"arbitrary":"sensitive"}},
        "modelRequests":[{"index":1,"model":"m","inputTokens":50,"outputTokens":4,"arbitrary":"sensitive",
            "extra":{"counter":{"unit":"count","value":42,"source":"reported","text":"sensitive"},
                     "invalid":{"unit":"text","value":"sensitive","source":"reported"}}}]});
    let id: String = sqlx::query_scalar(
        "UPDATE jobs SET state='succeeded',selection=?,snapshot=? WHERE chat=? RETURNING id",
    )
    .bind(json!({"model":"m"}).to_string())
    .bind(snap.to_string())
    .bind(chat)
    .fetch_one(&f.app.db)
    .await
    .unwrap();
    let route = format!("{path}/diagnostics/requests/{id}");
    let rows = f.get(&route, "owner", StatusCode::OK).await;
    assert_eq!(rows["requests"][0]["inputTokens"], 50);
    assert_eq!(rows["requests"][0]["extra"]["counter"]["value"], 42);
    assert!(rows["requests"][0]["extra"]["invalid"].is_null());
    assert!(!rows.to_string().contains("sensitive"));
    f.get(&route, "other", StatusCode::NOT_FOUND).await;
    f.get(
        &format!("{path}/diagnostics/requests/unknown"),
        "owner",
        StatusCode::NOT_FOUND,
    )
    .await;
    sqlx::query(
        "INSERT INTO jobs(id,chat,selection,text,context,state,reason,snapshot)
        VALUES('part',?,?,'hello','none','failed','',?)",
    )
    .bind(chat)
    .bind(json!({"model":"m"}).to_string())
    .bind(
        json!({"ref":snap["ref"],"result":{"usage":{"inputTokens":0,"partial":true}}}).to_string(),
    )
    .execute(&f.app.db)
    .await
    .unwrap();
    let ui = f
        .get(&format!("{path}/diagnostics"), "owner", StatusCode::OK)
        .await;
    assert!(!ui.to_string().contains("sensitive"));
    assert_eq!(ui["models"][0]["usage"]["totalTokens"], 54);
    assert_eq!(ui["models"][0]["coverage"]["inputTokens"], 2);
    assert_eq!(ui["models"][0]["coverage"]["cachedInputTokens"], 1);
    let response = report(&f, json!({"chatId":chat,"groupBy":"model"})).await;
    assert_eq!(response["items"][0]["modelName"], "m");
    assert_eq!(response["items"][0]["provider"], "test.provider");
    let usage = &response["totals"]["model"];
    assert_eq!(usage["reportedTokens"], 54);
    assert_eq!(usage["partialTurns"], 1);
    assert_eq!(usage["estimatedTurns"], 0);
    assert_eq!(usage["reasoningOutputTokens"], 2);
}
