use super::*;

// Model the reported run with synthetic blocks. The two arrays in the
// snapshot cannot by themselves express these two separate tool groups.
fn blocks(job: &str) -> Value {
    let mut s = snapshot("s", job, "succeeded").0;
    s["messages"] = json!([
        {"id":"a","role":"assistant","text":"Checking"},
        {"id":"b","role":"assistant","text":"Found it"},
        {"id":"c","role":"assistant","text":"Done"}
    ]);
    s["tools"] = Value::Array(
        (1..=20)
            .map(|i| json!({"id":i.to_string(),"state":"completed","name":format!("call_{i}")}))
            .collect(),
    );
    s["result"] = json!({"messageId":"c","text":"Checking\n\nFound it\n\nDone"});
    s["lastSequence"] = json!("25");
    s["cursor"] = json!("25");
    s
}

pub(super) fn events(job: &str, uri: Uri) -> Response {
    if job == "timeline-expired" {
        return StatusCode::GONE.into_response();
    }
    let from = match uri.query() {
        None if job != "timeline-incremental" => 0,
        Some("after=20") if job == "timeline-incremental" => 20,
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    let mut body = String::new();
    for n in from + 1..=25 {
        let (kind, data) = match n {
            1 => (
                "message.started",
                json!({"messageId":"a","text":"Checking"}),
            ),
            21 => (
                "message.started",
                json!({"messageId":"b","text":"Found it"}),
            ),
            22 => (
                "tool.completed",
                json!({"toolCallId":"1","name":"call_1","state":"completed"}),
            ),
            23 => ("tool.started", json!({"toolCallId":"20","name":"call_20"})),
            24 => ("message.started", json!({"messageId":"c","text":"Done"})),
            25 => (
                "message.completed",
                json!({"messageId":"b","text":"Found it"}),
            ),
            _ => (
                "tool.started",
                json!({"toolCallId":(n-1).to_string(),"name":format!("call_{}",n-1)}),
            ),
        };
        let event = json!({"schemaVersion":"agent-event.1","runId":job,"generation":job,"sequence":n.to_string(),
            "type":kind,"data":data,"source":{"agentId":"root"}});
        body.push_str(&format!("data: {event}\n\n"));
    }
    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
}

fn check(messages: &[Value]) {
    assert_eq!(messages.len(), 23);
    assert_eq!(messages[0]["text"], "Checking");
    for (i, t) in messages[1..20].iter().enumerate() {
        assert_eq!(t["text"], format!("call_{}", i + 1));
    }
    assert_eq!(messages[20]["text"], "Found it");
    assert_eq!(messages[21]["text"], "call_20");
    assert_eq!(messages[22]["text"], "Done");
}

#[tokio::test]
async fn keeps_first_event_order_across_snapshots_replay_and_reconnect() {
    let f = Fixture::new().await;
    let agent = f.app.core.agent("owner", &provider_ref()).unwrap();
    for job in [
        "timeline-complete",
        "timeline-truncated",
        "timeline-incremental",
    ] {
        let mut next = blocks(job);
        let mut old = Value::Null;
        if job == "timeline-truncated" {
            next["tools"].as_array_mut().unwrap().drain(..4);
            next["coverage"] = json!({"tools":"truncated","messages":"complete"});
        }
        if job == "timeline-incremental" {
            old = blocks(job);
            old["messages"].as_array_mut().unwrap().truncate(1);
            old["tools"].as_array_mut().unwrap().truncate(19);
            old["lastSequence"] = json!("20");
            old["cursor"] = json!("20");
            old["timeline"] = json!({"message:\"a\"":1});
            for i in 1..=19 {
                old["timeline"][format!("tool:\"{i}\"")] = json!(i + 1);
            }
        }
        next["observedAt"] = json!("2026-03-20T09:00:00Z");
        recovery::restore(&agent, job, &old, &mut next)
            .await
            .unwrap();
        if old.is_null() {
            assert_eq!(next["firstObservedAt"], next["observedAt"]);
        } else {
            assert!(next["firstObservedAt"].is_null());
        }
        let mut messages = vec![];
        api::transcript(&mut messages, job, &next);
        check(&messages);
        let mut again = blocks(job);
        again["observedAt"] = json!("2026-03-20T11:15:00Z");
        recovery::restore(&agent, job, &next, &mut again)
            .await
            .unwrap();
        assert_eq!(again["timeline"], next["timeline"]);
        assert_eq!(again["firstObservedAt"], next["firstObservedAt"]);
    }
    f.app.db.close().await;
}

#[tokio::test]
async fn archived_turns_recover_order_on_view_without_restarting_or_replacing_content() {
    let f = Fixture::new().await;
    for job in ["timeline-expired", "timeline-archive"] {
        let path = f.new_chat("Inspect").await;
        let chat = path.rsplit('/').next().unwrap();
        let s = blocks(job);
        sqlx::query("UPDATE jobs SET id=?,snapshot=?,state='succeeded',binding=? WHERE chat=?")
            .bind(job)
            .bind(s.to_string())
            .bind(json!({"provider":provider_ref()}).to_string())
            .bind(chat)
            .execute(&f.app.db)
            .await
            .unwrap();
        f.get(&path, "other", StatusCode::NOT_FOUND).await;
        let data = f
            .wait_for(&path, |v| {
                v["messages"][1]["text"] == "Checking" || job == "timeline-expired"
            })
            .await;
        if job == "timeline-archive" {
            check(&data["messages"].as_array().unwrap()[1..]);
        }
        let mut saved = tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                let raw: String = sqlx::query_scalar("SELECT snapshot FROM jobs WHERE id=?")
                    .bind(job)
                    .fetch_one(&f.app.db)
                    .await
                    .unwrap();
                let saved = read_json(&raw).unwrap();
                if saved["timeline"].is_object() || saved["timelineRetryAt"].is_number() {
                    break saved;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let field = if job == "timeline-expired" {
            "timelineRetryAt"
        } else {
            "timeline"
        };
        assert!(saved.as_object_mut().unwrap().remove(field).is_some());
        assert_eq!(saved, s);
    }
    assert!(f.log.lock().await.turns.is_empty());
    f.app.db.close().await;
}
