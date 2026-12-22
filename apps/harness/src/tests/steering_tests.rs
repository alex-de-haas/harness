use super::*;

#[derive(Default)]
pub(super) struct Agent {
    preparing: bool,
    reject: bool,
    unknown: bool,
    lose_first: bool,
    delivered: bool,
    controls: Vec<Value>,
}

pub(super) fn observe(log: &AgentLog, run: &str) -> Option<Json<Value>> {
    let agent = log.live.as_ref()?;
    if log.turns.first()?.0 != run {
        return None;
    }
    let session = log.session["ref"]["id"].as_str()?;
    if agent.preparing {
        let mut data = snapshot(session, run, "queued").0;
        data["phase"] = json!("preparing");
        data["liveInput"] = json!(false);
        return Some(Json(data));
    }
    let state = if agent.delivered {
        "succeeded"
    } else {
        "running"
    };
    let mut data = snapshot(session, run, state).0;
    data["liveInput"] = json!(!agent.delivered);
    data["messages"].as_array_mut()?.insert(
        0,
        json!({"role":"assistant","id":"status","text":"Starting","state":"complete"}),
    );
    Some(Json(data))
}

pub(super) async fn control(
    State(log): State<SharedLog>,
    Param(run): Param<String>,
    Json(body): Json<Value>,
) -> Response {
    let mut log = log.lock().await;
    assert_eq!(log.turns[0].0, run);
    assert_eq!(body["command"], "steer");
    assert_eq!(body["expectedGeneration"], run);
    assert_eq!(body["expectedRevision"], "1");
    assert_eq!(body["text"], "Follow up");
    let live = log.live.as_mut().unwrap();
    live.controls.push(body.clone());
    if live.reject {
        return (
            StatusCode::CONFLICT,
            Json(json!({"error":{"code":"run_fenced"}})),
        )
            .into_response();
    }
    live.delivered = true;
    if live.lose_first && live.controls.len() == 1 {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    Json(
        json!({"requestId":body["requestId"],"run":{"id":run,"provider":provider_ref()},
        "revision":"2","state":if live.unknown{"unknown"}else{"applied"}}),
    )
    .into_response()
}

async fn start(agent: Agent) -> (Fixture, String, tokio::task::JoinHandle<()>) {
    let f = Fixture::new().await;
    f.one_slot().await;
    f.log.lock().await.live = Some(agent);
    let path = f.new_chat("Begin").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    f.wait_for(&path, |v| v["liveInput"] == true).await;
    (f, path, worker)
}

#[tokio::test]
async fn follow_up_during_preparation_reaches_the_same_run_once_live_input_opens() {
    let f = Fixture::new().await;
    f.log.lock().await.live = Some(Agent {
        preparing: true,
        ..Default::default()
    });
    let path = f.new_chat("Begin").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let history = f
        .wait_for(&path, |v| v["live"].is_object() && v["liveInput"] == false)
        .await;
    let chat = &history["chat"];
    let request = json!({
        "requestId":id(), "text":"Follow up", "context":"none",
        "connectionId":chat["connectionId"], "profileId":chat["profileId"],
        "model":chat["model"], "effort":chat["effort"]
    });
    for _ in 0..2 {
        f.post(
            &format!("{path}/messages"),
            "owner",
            &request,
            StatusCode::OK,
        )
        .await;
    }
    let waiting = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(waiting["queue"].as_array().unwrap().len(), 1);
    assert_eq!(waiting["queue"][0]["awaitingLiveInput"], true);
    {
        let mut log = f.log.lock().await;
        let agent = log.live.as_mut().unwrap();
        assert!(agent.controls.is_empty());
        agent.preparing = false;
    }
    let run = history["live"]["job"].as_str().unwrap();
    f.post(
        &format!("{path}/runs/{run}/check"),
        "owner",
        &json!({}),
        StatusCode::OK,
    )
    .await;
    let done = f.wait_for(&path, |v| v["chat"]["status"] == "idle").await;
    assert_eq!(done["queue"], json!([]));
    assert_eq!(done["messages"][2]["text"], "Follow up");
    {
        let log = f.log.lock().await;
        assert_eq!(log.turns.len(), 1);
        assert_eq!(log.live.as_ref().unwrap().controls.len(), 1);
    }
    f.shutdown(worker).await;
}

#[tokio::test]
async fn editing_and_live_delivery_are_mutually_exclusive_even_during_startup() {
    let f = Fixture::new().await;
    let path = f.new_chat("Begin").await;
    let source: String = sqlx::query_scalar("UPDATE jobs SET state='starting' RETURNING id")
        .fetch_one(&f.app.db)
        .await
        .unwrap();
    let mut snapshot = snapshot("session", &source, "running").0;
    snapshot["liveInput"] = json!(true);
    for action in ["edit", "generation_change", "deliver"] {
        f.post(
            &format!("{path}/messages"),
            "owner",
            &json!({"requestId":id(),"text":"Follow up"}),
            StatusCode::OK,
        )
        .await;
        let history = f.get(&path, "owner", StatusCode::OK).await;
        let item = &history["queue"][0];
        assert_eq!(item["awaitingLiveInput"], true);
        assert_eq!(item["editable"], true);
        let edit = format!("{path}/queue/{}/edit", item["id"].as_str().unwrap());
        if action == "edit" {
            f.post(&edit, "owner", &json!({"requestId":id()}), StatusCode::OK)
                .await;
        }
        let mut tx = f.app.db.begin_with("BEGIN IMMEDIATE").await.unwrap();
        if action == "generation_change" {
            let mut initial = snapshot.clone();
            initial["liveInput"] = json!(false);
            initial["generation"] = json!("original");
            steering::reconsider(&mut tx, &source, &initial)
                .await
                .unwrap();
        }
        steering::reconsider(&mut tx, &source, &snapshot)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let after = f.get(&path, "owner", StatusCode::OK).await;
        if action == "deliver" {
            assert_eq!(after["delivering"], "Follow up");
            f.post(
                &edit,
                "owner",
                &json!({"requestId":id()}),
                StatusCode::CONFLICT,
            )
            .await;
        } else {
            assert!(after["delivering"].is_null());
        }
        if action == "generation_change" {
            assert_eq!(after["queue"][0]["awaitingLiveInput"], false);
            f.post(&edit, "owner", &json!({"requestId":id()}), StatusCode::OK)
                .await;
        } else {
            assert_eq!(after["queue"], json!([]));
        }
    }
}

#[tokio::test]
async fn applies_to_the_active_run_and_replays_the_same_command_after_a_lost_receipt() {
    for lose_first in [false, true] {
        let (f, path, worker) = start(Agent {
            lose_first,
            ..Default::default()
        })
        .await;
        let request = json!({"requestId":id(),"text":"Follow up"});
        for _ in 0..2 {
            f.post(
                &format!("{path}/messages"),
                "owner",
                &request,
                StatusCode::OK,
            )
            .await;
        }
        let worker = if lose_first {
            let pending = f
                .wait_for(&path, |v| {
                    v["delivering"] == "Follow up" && v["messages"][2]["role"] == "assistant"
                })
                .await;
            assert_eq!(pending["queue"], json!([]));
            worker.abort();
            let _ = worker.await;
            sqlx::query("UPDATE jobs SET retry_at=0")
                .execute(&f.app.db)
                .await
                .unwrap();
            tokio::spawn(engine::serve(f.app.clone()))
        } else {
            worker
        };
        let history = f.wait_for(&path, |v| v["chat"]["status"] == "idle").await;
        let messages = history["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0]["text"], "Begin");
        assert_eq!(messages[1]["text"], "Starting");
        assert_eq!(messages[2]["text"], "Follow up");
        assert_eq!(messages[3]["role"], "assistant");
        assert_eq!(history["queue"], json!([]));
        {
            let log = f.log.lock().await;
            assert_eq!(log.turns.len(), 1);
            let calls = &log.live.as_ref().unwrap().controls;
            assert_eq!(calls.len(), if lose_first { 2 } else { 1 });
            assert_eq!(calls.first(), calls.last());
        }
        let mode = if lose_first { "all" } else { "last" };
        f.post(
            &format!("{path}/messages"),
            "owner",
            &json!({
                "requestId":id(),"text":"New turn","freshSession":true,"context":mode,
            }),
            StatusCode::OK,
        )
        .await;
        f.finished(&path, 2).await;
        let log = f.log.lock().await;
        let context = context_text(&log.turns[1].1, "conversation");
        if lose_first {
            let before = context.find("Starting").unwrap();
            let follow = context.find("Follow up").unwrap();
            let after = context.find("Answer to").unwrap();
            assert!(before < follow && follow < after);
        } else {
            assert_eq!(context, messages[3]["text"]);
        }
        drop(log);
        f.shutdown(worker).await;
    }
}

#[tokio::test]
async fn terminal_unknown_receipt_is_visible_and_never_resubmitted_as_a_prompt() {
    let (f, path, worker) = start(Agent {
        unknown: true,
        ..Default::default()
    })
    .await;
    f.post(
        &format!("{path}/messages"),
        "owner",
        &json!({"requestId":id(),"text":"Follow up"}),
        StatusCode::OK,
    )
    .await;
    let history = f.wait_for(&path, |v| v["chat"]["status"] == "idle").await;
    assert_eq!(history["messages"][2]["deliveryUnknown"], true);
    assert_eq!(history["queue"], json!([]));
    assert_eq!(f.log.lock().await.turns.len(), 1);
    f.shutdown(worker).await;
}

#[tokio::test]
async fn private_messages_never_steer_a_turn_reported_to_the_parent() {
    let (f, path, worker) = start(Agent::default()).await;
    sqlx::query(
        "INSERT INTO delegated_chats(child,job,parent_job,profile,revision)
         SELECT chat,id,?,?,1 FROM jobs WHERE state='running'",
    )
    .bind(id())
    .bind(id())
    .execute(&f.app.db)
    .await
    .unwrap();
    let history = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(history["liveInput"], false);
    f.post(
        &format!("{path}/messages"),
        "owner",
        &json!({"requestId":id(),"text":"Private message"}),
        StatusCode::OK,
    )
    .await;
    let history = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(history["queue"][0]["text"], "Private message");
    assert!(history["delivering"].is_null());
    assert!(
        f.log
            .lock()
            .await
            .live
            .as_ref()
            .unwrap()
            .controls
            .is_empty()
    );
    f.shutdown(worker).await;
}

#[tokio::test]
async fn rejected_input_keeps_its_queue_position_and_cannot_bypass_an_earlier_turn() {
    let (f, path, worker) = start(Agent {
        reject: true,
        ..Default::default()
    })
    .await;
    let post = format!("{path}/messages");
    f.post(
        &post,
        "owner",
        &json!({"requestId":id(),"text":"Follow up"}),
        StatusCode::OK,
    )
    .await;
    f.wait_for(&path, |v| v["queue"][0]["text"] == "Follow up")
        .await;
    f.post(
        &post,
        "owner",
        &json!({"requestId":id(),"text":"Next"}),
        StatusCode::OK,
    )
    .await;
    let history = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(history["queue"][1]["text"], "Next");
    assert_eq!(history["liveInput"], false);
    {
        let log = f.log.lock().await;
        assert_eq!(log.turns.len(), 1);
        assert_eq!(log.live.as_ref().unwrap().controls.len(), 1);
    }
    f.shutdown(worker).await;
}

#[tokio::test]
async fn changing_target_or_context_and_attaching_files_always_queues() {
    for kind in ["model", "context", "attachment"] {
        let (f, path, worker) = start(Agent::default()).await;
        let mut body = json!({"requestId":id(),"text":"Test"});
        match kind {
            "model" => {
                let chat = f.get(&path, "owner", StatusCode::OK).await;
                body["connectionId"] = chat["chat"]["connectionId"].clone();
                body["model"] = json!("reviewer");
                body["effort"] = json!("high");
            }
            "context" => body["freshSession"] = json!(true),
            _ => {
                let file = id();
                sqlx::query("INSERT INTO input_files(id,owner,name,mime,digest,data) VALUES(?,'alice','test','text/plain','digest',x'45')")
                    .bind(&file).execute(&f.app.db).await.unwrap();
                body["fileIds"] = json!([file]);
            }
        }
        f.post(&format!("{path}/messages"), "owner", &body, StatusCode::OK)
            .await;
        let history = f.get(&path, "owner", StatusCode::OK).await;
        assert_eq!(history["queue"][0]["text"], "Test");
        assert!(
            f.log
                .lock()
                .await
                .live
                .as_ref()
                .unwrap()
                .controls
                .is_empty()
        );
        f.shutdown(worker).await;
    }
}
