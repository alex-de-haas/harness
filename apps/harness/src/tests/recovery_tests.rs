use super::*;

pub(super) async fn events(
    State(log): State<SharedLog>,
    Param(job): Param<String>,
    uri: Uri,
) -> Response {
    if let Some(feed) = &mut log.lock().await.stream {
        return feed.open(uri);
    }
    if job == "live" {
        return super::live_tests::events(uri);
    }
    if job.starts_with("timeline-") {
        return super::timeline_tests::events(&job, uri);
    }
    let from_start = job == "repair" && uri.query().is_none();
    if uri.query() != Some("after=1") && !from_start {
        return StatusCode::GONE.into_response();
    }
    let mut body = String::from(": ready\r\n\r\n");
    for (n, kind, data) in [
        (1, "message.started", json!({"messageId":"m","text":"Hi"})),
        (2, "message.delta", json!({"messageId":"m","text":" again"})),
        (3, "message.completed", json!({"messageId":"m"})),
        (
            4,
            "tool.started",
            json!({"toolCallId":"t","name":"read","input":{"path":"a"},"state":"running"}),
        ),
        (
            5,
            "tool.completed",
            json!({"toolCallId":"t","name":"read","output":"ok","state":"completed"}),
        ),
    ] {
        if n == 1 && !from_start {
            continue;
        }
        let generation = if job == "other" {
            "wrong"
        } else {
            job.as_str()
        };
        let e = json!({"schemaVersion":"agent-event.1","runId":job,"generation":generation,
            "sequence":n.to_string(),"type":kind,"data":data,"source":{"agentId":"root"}});
        body.push_str(&format!("id: {n}\r\nevent: agent\r\ndata: {e}\r\n\r\n"));
    }
    (
        [(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")],
        body,
    )
        .into_response()
}

#[tokio::test]
async fn repairs_a_gap_even_if_the_provider_watermark_has_not_advanced() {
    let f = Fixture::new().await;
    let agent = f.app.core.agent("owner", &provider_ref()).unwrap();
    let mut next = snapshot("s", "repair", "running").0;
    next["lastSequence"] = json!("5");
    next["coverage"] = json!({"messages":"truncated","tools":"truncated"});
    let mut old = next.clone();
    old["messages"] = json!([{"id":"m","text":"Hi ag"}]);
    old["historyPartial"] = json!(true);
    recovery::restore(&agent, "repair", &old, &mut next)
        .await
        .unwrap();
    assert_eq!(next["messages"][0]["text"], "Hi again");
    assert_eq!(next["historyPartial"], false);
    f.app.db.close().await;
}

#[tokio::test]
async fn revoked_assignment_after_lost_start_is_fenced_before_releasing_its_slot() {
    let f = Fixture::new().await;
    f.log.lock().await.scenario = Scenario::LoseReplies;
    let path = f.new_chat("Delegated work").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    f.wait_for(&path, |v| v["chat"]["error"].is_string()).await;
    worker.abort();
    let _ = worker.await;
    // Model a saved assignment whose profile was deleted during the outage.
    sqlx::query(
        "INSERT INTO delegated_chats(child,job,parent_job,profile,revision)
        SELECT chat,id,'parent','removed',1 FROM jobs WHERE state='starting'",
    )
    .execute(&f.app.db)
    .await
    .unwrap();
    sqlx::query("UPDATE jobs SET retry_at=0")
        .execute(&f.app.db)
        .await
        .unwrap();
    f.log.lock().await.scenario = Scenario::MissingAdmission;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    f.wait_for(&path, |v| v["chat"]["status"] == "interrupted")
        .await;
    let log = f.log.lock().await;
    assert_eq!(log.turns.len(), 1);
    let stop: Value = serde_json::from_slice(&log.stops[0]).unwrap();
    assert_eq!(
        stop["fenceIfNotAdmitted"]["startDigest"],
        providers::fingerprint(&log.turns[0].1)
    );
    assert_eq!(stop["fenceIfNotAdmitted"]["sessionId"], log.sessions[0]);
    assert!(log.stop_polls >= 2);
    drop(log);
    let state: String = sqlx::query_scalar("SELECT state FROM jobs")
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    assert_eq!(state, "cancelled");
    f.shutdown(worker).await;
}

#[tokio::test]
async fn keeps_the_replayable_tail_when_the_journal_start_expired() {
    let f = Fixture::new().await;
    let agent = f.app.core.agent("owner", &provider_ref()).unwrap();
    let mut old = snapshot("s", "tail", "running").0;
    old["messages"] = json!([{"id":"m","role":"assistant","text":"Hi"}]);
    old["historyPartial"] = json!(true);
    for state in ["running", "succeeded"] {
        let mut next = snapshot("s", "tail", state).0;
        next["lastSequence"] = json!("5");
        next["coverage"] = json!({"messages":"truncated","tools":"truncated"});
        recovery::restore(&agent, "tail", &old, &mut next)
            .await
            .unwrap();
        assert_eq!(next["messages"][0]["text"], "Hi again");
        assert_eq!(next["tools"][0]["output"], "ok");
        assert_eq!(next["historyPartial"], true);
    }
    f.app.db.close().await;
}

#[tokio::test]
async fn recovers_evicted_events_without_overwriting_control_state_or_replaying_commands() {
    let f = Fixture::new().await;
    let agent = f.app.core.agent("owner", &provider_ref()).unwrap();
    for job in ["normal", "expired", "other"] {
        let mut old = snapshot("s", job, "running").0;
        if job == "expired" {
            old["cursor"] = json!("lost");
        }
        old["messages"] = json!([{"id":"m","role":"assistant","text":"Hi"}]);
        let mut next = snapshot("s", job, "succeeded").0;
        next["lastSequence"] = json!("5");
        next["coverage"] = json!({"messages":"truncated","tools":"truncated"});
        recovery::restore(&agent, job, &old, &mut next)
            .await
            .unwrap();
        assert_eq!(next["state"], "succeeded");
        assert_eq!(next["messages"].as_array().unwrap().len(), 2);
        if job == "normal" {
            assert_eq!(next["messages"][0]["text"], "Hi again");
            assert_eq!(next["tools"][0]["state"], "completed");
            assert_eq!(next["tools"][0]["input"]["path"], "a");
            assert_eq!(next["tools"][0]["output"], "ok");
            assert_eq!(next["historyPartial"], false);
        } else {
            assert_eq!(next["messages"][0]["text"], "Hi");
            assert_eq!(next["historyPartial"], true);
        }
        let mut stale = old.clone();
        assert!(
            recovery::restore(&agent, job, &next, &mut stale)
                .await
                .is_err()
        );
    }
    assert!(f.log.lock().await.turns.is_empty());
    f.app.db.close().await;
}

#[tokio::test]
async fn same_model_fresh_context_is_queued_once_and_only_carries_requested_text() {
    let f = Fixture::new().await;
    let path = f.new_chat("Original prompt").await;
    let request = json!({"requestId":id(),"text":"Follow up","context":"last","freshSession":true});
    for _ in 0..2 {
        f.post(
            &format!("{path}/messages"),
            "owner",
            &request,
            StatusCode::OK,
        )
        .await;
    }
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let messages = f.finished(&path, 2).await;
    assert_eq!(messages[0]["text"], "Original prompt");
    let log = f.log.lock().await;
    assert_eq!(log.turns.len(), 2);
    assert_eq!(log.sessions.len(), 2);
    assert_ne!(log.sessions[0], log.sessions[1]);
    let second = &log.turns[1].1;
    assert_eq!(second["continuation"], "start");
    assert_eq!(context_text(second, "conversation"), messages[1]["text"]);
    drop(log);
    f.shutdown(worker).await;
}

#[tokio::test]
async fn native_children_and_recheck_are_bound_to_the_actual_run_and_its_owner() {
    let f = Fixture::new().await;
    let path = f.new_chat("Review").await;
    let chat = path.rsplit('/').next().unwrap();
    let job: String = sqlx::query_scalar("SELECT id FROM jobs WHERE chat=?")
        .bind(chat)
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    let mut data = snapshot("s", &job, "running").0;
    data["freshness"] = json!("last_known");
    data["agents"] = json!([{"agentId":"child","state":"succeeded","prompt":"Private task","response":"Private answer"}]);
    data["messages"] = json!([{"id":"c","source":{"agentId":"child"},"text":"Private message","role":"assistant"}]);
    data["tools"] =
        json!([{"id":"t","source":{"agentId":"child"},"state":"completed","name":"example"}]);
    assert!(api::answer(&data).is_empty());
    sqlx::query("UPDATE jobs SET state='running',snapshot=?,retry_at=unixepoch()+500 WHERE chat=?")
        .bind(data.to_string())
        .bind(chat)
        .execute(&f.app.db)
        .await
        .unwrap();
    let history = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(history["recovery"]["interrupted"], true);
    assert_eq!(history["messages"][1]["agents"][0]["id"], "child");
    assert!(!history.to_string().contains("Private"));
    let detail = format!("{path}/runs/{job}/agents/child");
    f.get(&detail, "other", StatusCode::NOT_FOUND).await;
    let result = f.get(&detail, "owner", StatusCode::OK).await;
    assert_eq!(result["prompt"], "Private task");
    assert_eq!(result["messages"][0], "Private message");
    assert_eq!(result["tools"][0]["name"], "example");
    let check = format!("{path}/runs/{job}/check");
    f.post(&check, "other", &json!({}), StatusCode::NOT_FOUND)
        .await;
    f.post(&check, "owner", &json!({}), StatusCode::OK).await;
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM jobs WHERE id=? AND state='running' AND retry_at<=unixepoch()",
    )
    .bind(&job)
    .fetch_one(&f.app.db)
    .await
    .unwrap();
    assert_eq!(count, 1);
    f.app.db.close().await;
}
