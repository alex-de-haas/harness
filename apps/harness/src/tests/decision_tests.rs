use super::*;

pub(super) struct Question {
    reserved: String,
    phase: &'static str,
    posts: Vec<Value>,
    lose_receipt: bool,
}

impl Question {
    fn new(phase: &'static str) -> Self {
        Self {
            reserved: id(),
            phase,
            posts: vec![],
            lose_receipt: false,
        }
    }
}

pub(super) fn observe(log: &mut AgentLog, run: &str) -> Option<Json<Value>> {
    let q = log.decision.as_ref()?;
    let sid = log.session["ref"]["id"].as_str()?.to_owned();
    if run == q.reserved && log.turns.len() == 1 {
        let mut data = snapshot(&sid, run, "queued").0;
        data["stopConfirmed"] = json!(true);
        return Some(Json(data));
    }
    if run != log.turns.first()?.0 {
        return None;
    }
    let mut data = snapshot(
        &sid,
        run,
        if q.phase == "executing" {
            "running"
        } else {
            "succeeded"
        },
    )
    .0;
    data["pending"] = json!([{"id":"choose","revision":"7","kind":"question","delivery":"next_turn",
        "questions":[{"id":"plan","text":"Which plan?","options":[{"id":"a","label":"First"}],"allowText":false},
        {"id":"why","text":"Reason?","allowText":true}]}]);
    if q.phase != "executing" {
        if q.phase == "withdrawn" {
            data["pending"] = json!([]);
        }
        data["revision"] = json!("9");
        log.session["nativeState"] = json!("available");
        log.session["revision"] = json!("42");
        if q.phase == "parked" {
            data["phase"] = json!("parked");
            data["state"] = json!("waiting_for_input");
            data["result"] = Value::Null;
            data["messages"] = json!([]);
        }
    }
    Some(Json(data))
}

pub(super) async fn respond(
    State(log): State<SharedLog>,
    Param(run): Param<String>,
    Json(body): Json<Value>,
) -> Response {
    let mut log = log.lock().await;
    assert_eq!(log.turns[0].0, run);
    let q = log.decision.as_mut().unwrap();
    if q.phase == "live" {
        assert_eq!(body["expectedGeneration"], run);
        assert_eq!(body["expectedRevision"], "1");
        q.posts.push(body.clone());
        return Json(
            json!({"requestId":body["requestId"],"run":{"id":run,"provider":provider_ref()},
            "generation":run,"revision":"2","state":"applied"}),
        )
        .into_response();
    }
    assert_ne!(q.phase, "executing");
    assert_eq!(body["expectedGeneration"], run);
    assert_eq!(body["expectedRevision"], "9");
    assert_eq!(body["decisionRevision"], "7");
    assert_eq!(
        body["response"]["answers"],
        json!({"plan":"a","why":"simpler"})
    );
    q.posts.push(body.clone());
    if q.lose_receipt && q.posts.len() == 1 {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    if matches!(q.phase, "superseded" | "reservation-superseded") {
        return Json(json!({"requestId":body["requestId"],"run":{"id":run,"provider":provider_ref()},"generation":run,
        "revision":"10","state":if q.phase=="superseded" {"superseded"}else{"applied"},
        "continuation":if q.phase=="superseded" {Value::Null}else{json!({"state":"superseded","run":{"provider":provider_ref(),"id":q.reserved}})}})).into_response();
    }
    Json(json!({"requestId":body["requestId"],"run":{"id":run,"provider":provider_ref()},"generation":run,
        "revision":"10","state":"applied","continuation":{"state":"awaiting_authorization",
            "run":{"provider":provider_ref(),"id":q.reserved}}})).into_response()
}

fn reply(card: &Value) -> Value {
    json!({"requestId":id(),"runId":card["runId"],"generation":card["generation"],
        "decisionId":card["id"],"decisionRevision":card["revision"],
        "response":{"kind":"question","answers":{"plan":"a","why":"simpler"}}})
}

fn dismissal(card: &Value) -> Value {
    json!({"runId":card["runId"],"generation":card["generation"],
        "decisionId":card["id"],"decisionRevision":card["revision"]})
}

#[tokio::test]
async fn dismissal_survives_run_completion_and_restart_without_answering() {
    let f = Fixture::new().await;
    f.log.lock().await.decision = Some(Question::new("executing"));
    let path = f.new_chat("Plan").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let initial = f
        .wait_for(&path, |v| v["pending"][0]["id"] == "choose")
        .await;
    let card = &initial["pending"][0];
    let target = format!("{path}/dismiss");
    let body = dismissal(card);
    f.post(&target, "other", &body, StatusCode::CONFLICT).await;
    for field in ["generation", "decisionRevision", "runId", "decisionId"] {
        let mut wrong = body.clone();
        wrong[field] = json!("stale");
        f.post(&target, "owner", &wrong, StatusCode::CONFLICT).await;
    }
    for _ in 0..2 {
        assert_eq!(
            f.post(&target, "owner", &body, StatusCode::OK).await["ok"],
            true
        );
    }
    f.post(&target, "other", &body, StatusCode::CONFLICT).await;
    f.post(
        &format!("{path}/respond"),
        "owner",
        &reply(card),
        StatusCode::CONFLICT,
    )
    .await;
    let current = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(current["chat"]["status"], "running");
    assert_eq!(current["pending"], json!([]));
    assert_eq!(current["queue"], json!([]));
    f.log.lock().await.decision.as_mut().unwrap().phase = "terminal";
    f.wait_for(&path, |v| v["chat"]["status"] == "idle").await;
    let db = database(&f._dir.path().join("test.sqlite3")).await.unwrap();
    db.close().await;
    assert_eq!(
        f.get("/api/attention", "owner", StatusCode::OK).await["items"],
        json!([])
    );
    assert_eq!(
        f.get("/api/chats", "owner", StatusCode::OK).await["chats"][0]["pendingCount"],
        0
    );
    // The provider still sees its original question. A new revision is actionable.
    let changed = sqlx::query(
        "UPDATE jobs SET snapshot=json_set(snapshot,'$.pending[0].revision','8')
        WHERE snapshot->>'$.pending[0].revision'='7'",
    )
    .execute(&f.app.db)
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    f.post(&target, "owner", &body, StatusCode::OK).await;
    assert_eq!(
        f.get(&path, "owner", StatusCode::OK).await["pending"][0]["revision"],
        "8"
    );
    {
        let log = f.log.lock().await;
        assert!(log.stops.is_empty() && log.decision.as_ref().unwrap().posts.is_empty());
        assert_eq!(log.turns.len(), 1);
    }
    f.shutdown(worker).await;
}

#[tokio::test]
async fn dismissal_is_scoped_to_one_optional_card_and_keeps_mandatory_decisions() {
    let f = Fixture::new().await;
    let path = f.new_chat("Decisions").await;
    let pending = json!([
        {"id":"optional","revision":"1","kind":"question","delivery":"next_turn"},
        {"id":"other","revision":"1","kind":"question","delivery":"next_turn"},
        {"id":"blocking","revision":"1","kind":"question","delivery":"continue_run"},
        {"id":"live","revision":"1","kind":"question","delivery":"continue_run","isBlocking":false},
        {"id":"mandatory","revision":"1","kind":"question","delivery":"continue_run","isBlocking":true},
        {"id":"permission","revision":"1","kind":"approval","delivery":"next_turn"}
    ]);
    sqlx::query("UPDATE jobs SET state='running',pending=6,snapshot=?")
        .bind(json!({"generation":"g","pending":pending}).to_string())
        .execute(&f.app.db)
        .await
        .unwrap();
    let initial = f.get(&path, "owner", StatusCode::OK).await;
    let target = format!("{path}/dismiss");
    for card in initial["pending"].as_array().unwrap() {
        let status = match card["id"].as_str().unwrap() {
            "other" => continue,
            "optional" | "live" => StatusCode::OK,
            _ => StatusCode::CONFLICT,
        };
        f.post(&target, "owner", &dismissal(card), status).await;
        if card["id"] == "live" {
            f.post(
                &format!("{path}/respond"),
                "owner",
                &reply(card),
                StatusCode::CONFLICT,
            )
            .await;
        }
    }
    let page = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(page["chat"]["pendingCount"], 4);
    assert_eq!(page["pending"].as_array().unwrap().len(), 4);
    let inbox = f.get("/api/attention", "owner", StatusCode::OK).await;
    let items = inbox["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);
    assert!(
        items
            .iter()
            .all(|i| i["decision"]["id"] != "optional" && i["decision"]["id"] != "live")
    );
    f.app.db.close().await;
}

#[tokio::test]
async fn live_question_responds_without_creating_a_second_turn() {
    let f = Fixture::new().await;
    let path = f.new_chat("Plan").await;
    let run: String = sqlx::query_scalar("SELECT id FROM jobs")
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    let card = json!({"runId":run,"generation":run,"id":"choose","revision":"7","kind":"question",
        "delivery":"continue_run","isBlocking":false});
    sqlx::query("UPDATE jobs SET state='running',snapshot=?,binding=?,pending=1")
        .bind(json!({"generation":run,"revision":"1","pending":[card]}).to_string())
        .bind(json!({"provider":provider_ref()}).to_string())
        .execute(&f.app.db)
        .await
        .unwrap();
    {
        let mut log = f.log.lock().await;
        log.turns.push((run, Value::Null));
        log.decision = Some(Question::new("live"));
    }
    let result = f
        .post(
            &format!("{path}/respond"),
            "owner",
            &reply(&card),
            StatusCode::OK,
        )
        .await;
    assert_eq!(result["state"], "applied");
    assert_eq!(
        f.get(&path, "owner", StatusCode::OK).await["queue"],
        json!([])
    );
    assert_eq!(f.log.lock().await.decision.as_ref().unwrap().posts.len(), 1);
    f.app.db.close().await;
}

#[tokio::test]
async fn async_decision_waits_for_stop_then_uses_exact_reservation() {
    let f = Fixture::new().await;
    f.one_slot().await;
    f.log.lock().await.decision = Some(Question::new("executing"));
    let path = f.new_chat("Plan").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let initial = f
        .wait_for(&path, |v| v["pending"][0]["id"] == "choose")
        .await;
    let body = reply(&initial["pending"][0]);
    let target = format!("{path}/respond");
    for _ in 0..2 {
        assert_eq!(
            f.post(&target, "owner", &body, StatusCode::OK).await["state"],
            "queued"
        );
    }
    f.post(
        &target,
        "owner",
        &reply(&initial["pending"][0]),
        StatusCode::CONFLICT,
    )
    .await;
    let queued = f.get(&path, "owner", StatusCode::OK).await;
    f.post(
        &format!("{path}/dismiss"),
        "owner",
        &dismissal(&initial["pending"][0]),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(queued["queue"].as_array().unwrap().len(), 1);
    assert_eq!(queued["queue"][0]["editable"], false);
    f.post(
        &format!(
            "{path}/queue/{}/edit",
            queued["queue"][0]["id"].as_str().unwrap()
        ),
        "owner",
        &json!({"requestId":id()}),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(queued["pending"], json!([]));
    assert_eq!(queued["chat"]["pendingCount"], 0);
    assert_eq!(
        queued["queue"][0]["text"],
        "Which plan?\nFirst\n\nReason?\nsimpler"
    );
    assert_eq!(
        f.get("/api/attention", "owner", StatusCode::OK).await["items"],
        json!([])
    );
    let cancel = Request::delete(format!(
        "{path}/queue/{}",
        queued["queue"][0]["id"].as_str().unwrap()
    ))
    .header(header::AUTHORIZATION, "Bearer owner")
    .header("X-Harness-Request", "1")
    .body(Body::empty())
    .unwrap();
    f.send(cancel, StatusCode::OK).await;
    let card =
        f.get("/api/attention", "owner", StatusCode::OK).await["items"][0]["decision"].clone();
    assert_eq!(card, initial["pending"][0]);
    let answer = reply(&card);
    f.post(&target, "owner", &answer, StatusCode::OK).await;
    {
        let mut log = f.log.lock().await;
        let q = log.decision.as_mut().unwrap();
        assert!(q.posts.is_empty());
        q.phase = "terminal";
    }
    f.finished(&path, 2).await;
    {
        let log = f.log.lock().await;
        let q = log.decision.as_ref().unwrap();
        assert_eq!(log.sessions.len(), 1);
        assert_eq!(q.posts.len(), 1);
        assert_eq!(log.turns.len(), 2);
        let (run, command) = &log.turns[1];
        assert_eq!(run, &q.reserved);
        assert_eq!(command["continuation"], "resume");
        assert_eq!(command["expectedSessionRevision"], "42");
        assert_eq!(
            command["input"],
            json!({"decisionResponseRef":{"runId":card["runId"],"requestId":answer["requestId"]}})
        );
    }
    assert_eq!(
        f.get(&path, "owner", StatusCode::OK).await["pending"],
        json!([])
    );
    f.shutdown(worker).await;
}

#[tokio::test]
async fn async_decision_after_completion_or_parking_survives_lost_receipt() {
    for phase in ["parked", "terminal"] {
        let f = Fixture::new().await;
        let path = f.new_chat("Review").await;
        f.log.lock().await.decision = Some(Question {
            lose_receipt: true,
            ..Question::new(phase)
        });
        let worker = tokio::spawn(engine::serve(f.app.clone()));
        let initial = f
            .wait_for(&path, |v| {
                v["chat"]["status"] == "idle" && v["chat"]["pendingCount"] == 1
            })
            .await;
        let card = &initial["pending"][0];
        let target = format!("{path}/respond");
        // 0.6.0 persisted the actual question but reset the counter.
        sqlx::query("UPDATE jobs SET pending=0")
            .execute(&f.app.db)
            .await
            .unwrap();
        let reopened = database(&f._dir.path().join("test.sqlite3")).await.unwrap();
        reopened.close().await;
        assert_eq!(
            f.get("/api/attention", "owner", StatusCode::OK).await["items"][0]["decision"],
            *card
        );
        assert_eq!(
            f.get("/api/attention", "other", StatusCode::OK).await["items"],
            json!([])
        );
        f.post(&target, "other", &reply(card), StatusCode::CONFLICT)
            .await;
        let mut wrong = reply(card);
        wrong["decisionRevision"] = json!("5");
        f.post(&target, "owner", &wrong, StatusCode::CONFLICT).await;
        let mut invalid = reply(card);
        invalid["response"]["answers"]["plan"] = json!("other");
        f.post(&target, "owner", &invalid, StatusCode::BAD_REQUEST)
            .await;
        f.post(&target, "owner", &reply(card), StatusCode::OK).await;
        f.wait_for(&path, |v| v["chat"]["error"].is_string()).await;
        worker.abort();
        let _ = worker.await;
        sqlx::query("UPDATE jobs SET retry_at=0")
            .execute(&f.app.db)
            .await
            .unwrap();
        let worker = tokio::spawn(engine::serve(f.app.clone()));
        f.wait_for(&path, |v| {
            v["chat"]["status"] == "idle" && v["chat"]["pendingCount"] == 0
        })
        .await;
        {
            let log = f.log.lock().await;
            let q = log.decision.as_ref().unwrap();
            assert_eq!(q.posts.len(), 2);
            assert_eq!(q.posts[0], q.posts[1]);
            assert_eq!(log.turns.len(), 2);
            assert_eq!(log.turns[1].0, q.reserved);
        }
        f.shutdown(worker).await;
    }
}

#[tokio::test]
async fn async_decision_withdrawn_or_superseded_does_not_resurface_or_start_a_run() {
    for phase in ["withdrawn", "superseded", "reservation-superseded"] {
        let f = Fixture::new().await;
        let path = f.new_chat("Plan").await;
        f.log.lock().await.decision = Some(Question::new("terminal"));
        let worker = tokio::spawn(engine::serve(f.app.clone()));
        let initial = f
            .wait_for(&path, |v| {
                v["chat"]["status"] == "idle" && v["chat"]["pendingCount"] == 1
            })
            .await;
        f.log.lock().await.decision.as_mut().unwrap().phase = phase;
        f.post(
            &format!("{path}/respond"),
            "owner",
            &reply(&initial["pending"][0]),
            StatusCode::OK,
        )
        .await;
        let failed = f.wait_for(&path, |v| v["chat"]["status"] == "error").await;
        assert_eq!(failed["pending"], json!([]));
        assert_eq!(failed["chat"]["pendingCount"], 0);
        assert_eq!(f.log.lock().await.turns.len(), 1);
        assert_eq!(
            f.get("/api/attention", "owner", StatusCode::OK).await["items"],
            json!([])
        );
        assert_eq!(
            f.log.lock().await.decision.as_ref().unwrap().posts.len(),
            usize::from(phase != "withdrawn")
        );
        f.shutdown(worker).await;
    }
}

#[tokio::test]
async fn async_decision_cancelled_before_reservation_reopens_question() {
    let f = Fixture::new().await;
    let path = f.new_chat("Plan").await;
    f.log.lock().await.decision = Some(Question::new("terminal"));
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let initial = f
        .wait_for(&path, |v| {
            v["chat"]["status"] == "idle" && v["chat"]["pendingCount"] == 1
        })
        .await;
    worker.abort();
    let _ = worker.await;
    f.post(
        &format!("{path}/respond"),
        "owner",
        &reply(&initial["pending"][0]),
        StatusCode::OK,
    )
    .await;
    sqlx::query("UPDATE jobs SET state='stopping',stop_id=? WHERE state='queued'")
        .bind(id())
        .execute(&f.app.db)
        .await
        .unwrap();
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let after = f.wait_for(&path, |v| v["chat"]["pendingCount"] == 1).await;
    assert_eq!(initial["pending"], after["pending"]);
    assert!(
        f.log
            .lock()
            .await
            .decision
            .as_ref()
            .unwrap()
            .posts
            .is_empty()
    );
    f.shutdown(worker).await;
}
