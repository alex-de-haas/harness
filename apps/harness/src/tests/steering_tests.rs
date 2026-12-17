use super::*;

#[derive(Default)]
pub(super) struct Agent {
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
        let context = log.turns[1].1["context"][0]["text"].as_str().unwrap();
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
