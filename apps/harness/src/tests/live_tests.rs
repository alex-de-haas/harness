use super::*;

pub(super) fn events(uri: Uri) -> Response {
    if uri.query() != Some("after=1") {
        return StatusCode::GONE.into_response();
    }
    let mut body = String::new();
    for (n, kind, data) in [
        (2, "message.delta", json!({"messageId":"m","text":" again"})),
        (
            3,
            "message.delta",
            json!({"messageId":"m","text":"secret child"}),
        ),
        (4, "message.delta", json!({"messageId":"m","text":"\nnext"})),
        (
            5,
            "tool.started",
            json!({"toolCallId":"t","name":"FileChange","state":"running","input":"secret arguments"}),
        ),
        (
            6,
            "tool.completed",
            json!({"toolCallId":"t","state":"completed","durationMs":27,"output":"secret output",
                "fileChanges":{"fileCount":1,"partial":false,"lines":{"additions":9,"deletions":3},
                    "files":[{"path":"src/lib.rs","kind":"update","lines":{"additions":9,"deletions":3}}]}}),
        ),
        (
            7,
            "message.completed",
            json!({"messageId":"m","text":"Final"}),
        ),
        (
            8,
            "message.delta",
            json!({"messageId":"m","text":"secret other generation"}),
        ),
    ] {
        let event = json!({"schemaVersion":"agent-event.1","runId":"live",
            "generation":if n == 8 {"different"} else {"live"},
            "sequence":n.to_string(),"type":kind,"data":data,
            "source":{"agentId":if n == 3 {"child"} else {"root"}}});
        body.push_str(&format!("data: {event}\r\n\r\n"));
    }
    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
}

#[tokio::test]
async fn live_frames_resume_from_the_owned_checkpoint_without_mutating_the_run() {
    let f = Fixture::new().await;
    let path = f.new_chat("Run").await;
    let uri = format!("{path}/live/live");
    let mut checkpoint = snapshot("s", "live", "running").0;
    checkpoint["messages"] = json!([
        {"id":"m","role":"assistant","text":"Hi","state":"streaming"},
        {"id":"m","role":"assistant","text":"secret initial","source":{"agentId":"child"}}
    ]);
    sqlx::query("UPDATE jobs SET id='live',binding=?,snapshot=?,state='running',session_id='s'")
        .bind(json!({"provider":provider_ref()}).to_string())
        .bind(checkpoint.to_string())
        .execute(&f.app.db)
        .await
        .unwrap();
    f.get(&uri, "other", StatusCode::NOT_FOUND).await;
    f.get(
        "/api/chats/another/live/live",
        "owner",
        StatusCode::NOT_FOUND,
    )
    .await;
    let req = Request::get(uri.as_str())
        .header(header::AUTHORIZATION, "Bearer owner")
        .body(Body::empty())
        .unwrap();
    let response = f.api.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/x-ndjson"
    );
    let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
    let body = std::str::from_utf8(&bytes).unwrap();
    assert!(!body.contains("secret"));
    let frames: Vec<Value> = body
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    // Adjacent fragments may arrive in the same or different batches.
    if frames.len() == 5 {
        assert_eq!(frames[0]["sequence"], "2");
        assert_eq!(frames[0]["message"]["text"], "Hi again");
    }
    let frames = &frames[frames.iter().position(|f| f["sequence"] == "4").unwrap()..];
    assert_eq!(frames.len(), 4);
    for (frame, seq) in frames.iter().zip(["4", "5", "6", "7"]) {
        assert_eq!(frame["job"], "live");
        assert_eq!(frame["sequence"], seq);
    }
    assert_eq!(frames[0]["message"]["id"], "live:message:\"m\"");
    assert_eq!(frames[0]["message"]["streaming"], true);
    assert_eq!(frames[0]["message"]["text"], "Hi again\nnext");
    assert_eq!(frames[1]["message"]["id"], "live:tool:\"t\"");
    assert_eq!(frames[1]["message"]["text"], "FileChange");
    assert!(frames[1]["message"]["fileChanges"].is_null());
    assert_eq!(frames[2]["message"]["state"], "completed");
    assert_eq!(frames[2]["message"]["durationMs"], 27);
    assert_eq!(frames[2]["message"]["fileChanges"]["lines"]["additions"], 9);
    assert_eq!(frames[3]["message"]["text"], "Final");
    assert_eq!(frames[3]["message"]["streaming"], false);
    let saved: String = sqlx::query_scalar("SELECT snapshot FROM jobs WHERE id='live'")
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    assert_eq!(saved, checkpoint.to_string());
    sqlx::query("UPDATE jobs SET state='succeeded' WHERE id='live'")
        .execute(&f.app.db)
        .await
        .unwrap();
    f.get(&uri, "owner", StatusCode::NOT_FOUND).await;
    f.app.db.close().await;
}
