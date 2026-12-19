use super::*;
use futures_util::StreamExt;
use std::convert::Infallible;
use tokio::{sync::mpsc, task::JoinHandle, time::timeout};

// Unlike the finite replay fixtures, this provider stays silent until driven by the test.
#[derive(Default)]
pub(super) struct Feed {
    tx: Option<mpsc::UnboundedSender<Bytes>>,
    opens: usize,
    reads: usize,
    observation: Option<Value>,
}

impl Feed {
    pub(super) fn open(&mut self, uri: Uri) -> Response {
        self.opens += 1;
        assert_eq!(uri.query(), Some("after=1"));
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(Bytes::from_static(b": ready\n\n")).unwrap();
        self.tx = Some(tx);
        let frames = futures_util::stream::unfold(rx, |mut rx| async move {
            Some((Ok::<_, Infallible>(rx.recv().await?), rx))
        });
        (
            [(header::CONTENT_TYPE, "text/event-stream")],
            Body::from_stream(frames),
        )
            .into_response()
    }

    fn send(&self, job: &str, n: u64, source: &str, kind: &str, data: Value) {
        let event = json!({"schemaVersion":"agent-event.1","runId":job,"generation":job,
            "sequence":n.to_string(),"revision":if kind=="run.updated" {"2"} else {"1"},
            "occurredAt":now(),"source":{"agentId":source},"type":kind,"data":data});
        self.tx
            .as_ref()
            .unwrap()
            .send(format!("id: {n}\nevent: agent\ndata: {event}\n\n").into())
            .unwrap();
    }
}

pub(super) fn read(log: &mut AgentLog, job: &str) -> Option<Json<Value>> {
    let feed = log.stream.as_mut()?;
    feed.reads += 1;
    let session = log.session["ref"]["id"].as_str().unwrap();
    Some(if !log.stops.is_empty() {
        snapshot(session, job, "cancelled")
    } else if let Some(observed) = &feed.observation {
        Json(observed.clone())
    } else {
        snapshot(session, job, "running")
    })
}

async fn start() -> (Fixture, JoinHandle<()>, String, String) {
    let f = Fixture::new().await;
    f.log.lock().await.stream = Some(Feed::default());
    let path = f.new_chat("Stream").await;
    let worker = tokio::spawn(engine::serve(f.app.clone()));
    let job = timeout(Duration::from_secs(5), async {
        loop {
            let log = f.log.lock().await;
            if log.stream.as_ref().unwrap().tx.is_some() {
                return log.turns[0].0.clone();
            }
            drop(log);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("worker did not subscribe");
    (f, worker, path, job)
}

// Observe SQLite directly. Fixture::wait_for would repeatedly wake the scheduler.
async fn confirmed(f: &Fixture, job: &str, state: &str) {
    timeout(Duration::from_secs(3), async {
        loop {
            let current: String = sqlx::query_scalar("SELECT state FROM jobs WHERE id=?")
                .bind(job)
                .fetch_one(&f.app.db)
                .await
                .unwrap();
            if current == state {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("no prompt confirmation");
    let log = f.log.lock().await;
    assert_eq!(log.turns.len(), 1);
    assert_eq!(log.stream.as_ref().unwrap().reads, 1);
}

async fn tab(f: &Fixture, uri: &str, sequence: &str) -> Body {
    let request = Request::get(uri)
        .header(header::AUTHORIZATION, "Bearer owner")
        .body(Body::empty())
        .unwrap();
    let response = f.api.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["x-harness-feed"], "shared");
    assert_eq!(response.headers()["x-harness-sequence"], sequence);
    response.into_body()
}

async fn preview(body: Body) {
    let mut frames = body.into_data_stream();
    while let Some(bytes) = frames.next().await {
        let frame: Value = serde_json::from_slice(&bytes.unwrap()).unwrap();
        assert!(!frame.to_string().contains("secret"));
        if frame["sequence"] == "12" {
            assert_eq!(frame["message"]["text"], "Hi!!!!!!!!!");
            return;
        }
    }
    panic!("preview ended early");
}

#[tokio::test]
async fn quiet_and_bursty_runs_share_one_feed_and_confirm_completion() {
    let (f, worker, path, job) = start().await;
    let uri = format!("{path}/live/{job}");
    let (left, right) = tokio::join!(tab(&f, &uri, "1"), tab(&f, &uri, "1"));
    let checks = f.checks.load(Ordering::Relaxed);
    {
        let log = f.log.lock().await;
        let feed = log.stream.as_ref().unwrap();
        feed.send(
            &job,
            2,
            "root",
            "message.started",
            json!({"messageId":"m","role":"assistant","text":"Hi"}),
        );
        feed.send(
            &job,
            3,
            "child",
            "message.delta",
            json!({"messageId":"m","text":"secret"}),
        );
        for n in 4..=12 {
            feed.send(
                &job,
                n,
                "root",
                "message.delta",
                json!({"messageId":"m","text":"!"}),
            );
        }
    }
    timeout(Duration::from_secs(2), async {
        tokio::join!(preview(left), preview(right));
    })
    .await
    .unwrap();
    for _ in 0..10 {
        f.app.wake.notify_one();
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(f.checks.load(Ordering::Relaxed), checks);
    {
        let mut log = f.log.lock().await;
        let mut final_state = snapshot(
            log.session["ref"]["id"].as_str().unwrap(),
            &job,
            "succeeded",
        )
        .0;
        final_state["lastSequence"] = json!("13");
        final_state["cursor"] = json!("13");
        let feed = log.stream.as_mut().unwrap();
        assert_eq!((feed.reads, feed.opens), (0, 1));
        feed.send(
            &job,
            13,
            "root",
            "run.updated",
            json!({"snapshot":final_state}),
        );
        feed.observation = Some(final_state);
    }
    confirmed(&f, &job, "succeeded").await;
    f.shutdown(worker).await;
}

#[tokio::test]
async fn gaps_and_stale_snapshots_recheck_the_same_run_without_releasing_its_slot() {
    tokio::join!(check_backoff(2), check_backoff(3));
}

async fn check_backoff(sequence: u64) {
    let (f, worker, path, job) = start().await;
    {
        let log = f.log.lock().await;
        // Either a valid event ahead of the snapshot or a gap at sequence 2.
        log.stream.as_ref().unwrap().send(
            &job,
            sequence,
            "root",
            "run.updated",
            json!({"snapshot":{"state":"succeeded","stopConfirmed":true}}),
        );
    }
    timeout(Duration::from_secs(2), async {
        while f.log.lock().await.stream.as_ref().unwrap().reads == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    for _ in 0..6 {
        f.app.wake.notify_one();
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let chat = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(chat["live"]["job"], job);
    assert_eq!(chat["live"]["sequence"], "1");
    {
        let mut log = f.log.lock().await;
        let terminal = snapshot(
            log.session["ref"]["id"].as_str().unwrap(),
            &job,
            "succeeded",
        )
        .0;
        let feed = log.stream.as_mut().unwrap();
        assert_eq!((feed.reads, feed.opens), (1, 1));
        feed.observation = Some(terminal);
    }
    f.finished(&path, 1).await;
    let log = f.log.lock().await;
    let feed = log.stream.as_ref().unwrap();
    assert_eq!((log.turns.len(), feed.reads, feed.opens), (1, 2, 1));
    drop(log);
    f.shutdown(worker).await;
}

#[tokio::test]
async fn manual_check_stop_and_unexpected_eof_reconcile_silent_runs() {
    for action in ["check", "stop", "eof"] {
        let (f, worker, path, job) = start().await;
        if action != "stop" {
            let mut log = f.log.lock().await;
            let finished = snapshot(
                log.session["ref"]["id"].as_str().unwrap(),
                &job,
                "succeeded",
            )
            .0;
            let feed = log.stream.as_mut().unwrap();
            feed.observation = Some(finished);
            if action == "eof" {
                feed.tx = None;
            }
        }
        if action != "eof" {
            let url = if action == "stop" {
                format!("{path}/stop")
            } else {
                format!("{path}/runs/{job}/check")
            };
            f.post(&url, "owner", &json!({}), StatusCode::OK).await;
        }
        confirmed(
            &f,
            &job,
            if action == "stop" {
                "cancelled"
            } else {
                "succeeded"
            },
        )
        .await;
        f.shutdown(worker).await;
    }
}

async fn saved_through(f: &Fixture, job: &str, sequence: &str) -> Value {
    timeout(Duration::from_secs(12), async {
        loop {
            let raw: String = sqlx::query_scalar("SELECT snapshot FROM jobs WHERE id=?")
                .bind(job)
                .fetch_one(&f.app.db)
                .await
                .unwrap();
            let saved = read_json(&raw).unwrap();
            if saved["lastSequence"] == sequence {
                return saved;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("snapshot did not advance")
}

#[tokio::test]
async fn image_keeps_its_live_position_through_later_messages_and_delivery() {
    let (f, worker, path, job) = start().await;
    let mut frames = tab(&f, &format!("{path}/live/{job}"), "1")
        .await
        .into_data_stream();
    let session = f.log.lock().await.session["ref"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut state = super::output_tests::image(&session, &job, false).0;
    let mut image = state["outputs"][0].clone();
    let position = format!("output:{}", image["id"].as_str().unwrap());
    let key = format!("{job}:{position}");
    state["lastSequence"] = json!("4");
    state["cursor"] = json!("4");
    state["messages"] = json!([{"id":"a","role":"assistant","text":"Planning"}]);
    state["tools"] = json!([{"id":"t","name":"read"}]);
    {
        let mut log = f.log.lock().await;
        let feed = log.stream.as_mut().unwrap();
        feed.observation = Some(state.clone());
        feed.send(
            &job,
            2,
            "root",
            "message.started",
            json!({"messageId":"a","text":"Planning"}),
        );
        feed.send(
            &job,
            3,
            "root",
            "tool.started",
            json!({"toolCallId":"t","name":"read"}),
        );
        image["url"] = json!("secret");
        feed.send(&job, 4, "root", "extension", json!({"output":image}));
    }
    for role in ["assistant", "tool", "output"] {
        let bytes = timeout(Duration::from_secs(3), frames.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let frame: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(frame["message"]["role"], role);
        if role == "output" {
            assert_eq!(frame["message"]["id"], key);
            assert_eq!(frame["message"]["output"], state["outputs"][0]);
        }
    }
    let saved = timeout(Duration::from_secs(3), saved_through(&f, &job, "4"))
        .await
        .unwrap();
    assert_eq!(saved["timeline"][position], 4);
    assert_eq!(saved["outputs"], json!([{"id":image["id"]}]));
    let live = f.get(&path, "owner", StatusCode::OK).await;
    assert_eq!(live["messages"][3]["id"], key);
    assert_eq!(live["messages"][3]["output"]["state"], "generating");
    {
        let mut done = super::output_tests::image(&session, &job, true).0;
        done["messages"] = state["messages"].take();
        done["messages"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"b","role":"assistant","text":"Next"}));
        done["tools"] = state["tools"].take();
        done["lastSequence"] = json!("6");
        done["cursor"] = json!("6");
        let mut log = f.log.lock().await;
        let feed = log.stream.as_mut().unwrap();
        feed.send(
            &job,
            5,
            "root",
            "message.completed",
            json!({"messageId":"b","text":"Next"}),
        );
        feed.send(
            &job,
            6,
            "root",
            "extension",
            json!({"output":done["outputs"][0]}),
        );
        feed.observation = Some(done);
    }
    let saved = f.finished(&path, 1).await;
    assert_eq!(saved[3]["output"]["state"], "saving");
    assert!(outputs::step(&f.app).await.unwrap());
    let history = f.get(&path, "owner", StatusCode::OK).await;
    let messages = history["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 5);
    assert_eq!(messages[1]["text"], "Planning");
    assert_eq!(messages[2]["text"], "read");
    assert_eq!(messages[3]["id"], key);
    assert_eq!(messages[3]["output"]["state"], "ready");
    assert_eq!(messages[4]["text"], "Next");
    assert_eq!(f.log.lock().await.stream.as_ref().unwrap().opens, 1);
    f.shutdown(worker).await;
}

#[tokio::test]
async fn progress_and_urgent_checks_reuse_one_stream_and_its_verified_history() {
    let (f, worker, path, job) = start().await;
    let uri = format!("{path}/live/{job}");
    let early = tab(&f, &uri, "1").await;
    let checks = f.checks.load(Ordering::Relaxed);
    let mut observation = {
        let mut log = f.log.lock().await;
        let mut state = snapshot(log.session["ref"]["id"].as_str().unwrap(), &job, "running").0;
        state["lastSequence"] = json!("3");
        state["cursor"] = json!("3");
        state["messages"] = json!([{"id":"m","role":"assistant","text":"Hi","state":"streaming"}]);
        state["tools"] = json!([{"id":"t","name":"read","state":"running"}]);
        let feed = log.stream.as_mut().unwrap();
        feed.observation = Some(state.clone());
        feed.send(
            &job,
            2,
            "root",
            "message.started",
            json!({"messageId":"m","role":"assistant","text":"Hi"}),
        );
        feed.send(
            &job,
            3,
            "root",
            "tool.started",
            json!({"toolCallId":"t","name":"read","state":"running"}),
        );
        state
    };
    // A normal progress timer still checks authority and saves a snapshot.
    let first = saved_through(&f, &job, "3").await;
    assert_eq!(first["timeline"], json!({"message:\"m\"":2,"tool:\"t\"":3}));
    assert!(f.checks.load(Ordering::Relaxed) > checks);
    let late = tab(&f, &uri, "3").await;
    {
        let mut log = f.log.lock().await;
        let feed = log.stream.as_mut().unwrap();
        assert_eq!((feed.reads, feed.opens), (1, 1));
        observation["lastSequence"] = json!("5");
        observation["cursor"] = json!("5");
        observation["coverage"] = json!({"messages":"truncated"});
        observation["messages"] = json!([]);
        feed.observation = Some(observation);
        feed.send(
            &job,
            4,
            "root",
            "message.delta",
            json!({"messageId":"m","text":"!"}),
        );
        feed.send(&job, 5, "root", "control.updated", json!({}));
    }
    let second = timeout(Duration::from_secs(3), saved_through(&f, &job, "5"))
        .await
        .unwrap();
    assert_eq!(second["historyPartial"], false);
    assert_eq!(second["messages"][0]["text"], "Hi!");
    for (body, expected) in [(early, vec!["2", "3", "4"]), (late, vec!["4"])] {
        let mut frames = body.into_data_stream();
        for seq in expected {
            let bytes = timeout(Duration::from_secs(2), frames.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let frame = read_json(std::str::from_utf8(&bytes).unwrap()).unwrap();
            assert_eq!(frame["sequence"], seq);
            if seq == "4" {
                assert_eq!(frame["message"]["text"], "Hi!");
            }
        }
    }
    let sender = {
        let log = f.log.lock().await;
        let feed = log.stream.as_ref().unwrap();
        assert_eq!((log.turns.len(), feed.reads, feed.opens), (1, 2, 1));
        feed.tx.clone().unwrap()
    };
    assert!(!sender.is_closed());
    f.post("/api/auth/logout", "owner", &json!({}), StatusCode::OK)
        .await;
    timeout(Duration::from_secs(2), sender.closed())
        .await
        .unwrap();
    f.shutdown(worker).await;
}
