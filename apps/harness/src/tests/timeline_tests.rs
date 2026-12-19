use super::*;

const FIRST: &str = "87654321-1234-4abc-8123-0123456789ab";
const SECOND: &str = "87654321-1234-4abc-8123-0123456789ac";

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
            2 if job == "timeline-images" => ("tool.started", json!({"toolCallId":"t"})),
            3 | 7 if job == "timeline-images" => (
                "extension",
                json!({"output":{"id":FIRST,"kind":"image","state":if n==3 {"generating"} else {"ready"}}}),
            ),
            4 if job == "timeline-images" => ("message.started", json!({"messageId":"b"})),
            5 | 6 if job == "timeline-images" => (
                "extension",
                json!({"output":{"id":SECOND,"kind":"image","state":if n==5 {"generating"} else {"ready"}}}),
            ),
            8 if job == "timeline-images" => ("message.completed", json!({"messageId":"c"})),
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

#[test]
fn native_group_stays_at_the_first_spawn_across_progress_and_final_snapshots() {
    let mut s = blocks("native");
    s["timeline"] = json!({"message:\"a\"":1,"tool:\"first\"":2,"message:\"b\"":3,
        "tool:\"second\"":4,"message:\"c\"":5});
    s["tools"] = json!([
        {"id":"first","name":"spawn"},
        {"id":"second","name":"spawn"}
    ]);
    // Agent IDs and completion order need not match the order of the calls.
    s["agents"] = json!([
        {"agentId":"a","parentAgentId":"root","parentToolCallId":"second","state":"succeeded"},
        {"agentId":"z","parentAgentId":"root","parentToolCallId":"first","state":"running"}
    ]);
    let mut live = s.clone();
    live["state"] = json!("running");
    live["stopConfirmed"] = json!(false);
    live["result"] = Value::Null;
    live["messages"].as_array_mut().unwrap().pop();
    s["agents"][1]["state"] = json!("succeeded");
    for snapshot in [&live, &s] {
        let mut messages = vec![json!({"role":"assistant","text":"Earlier turn"})];
        api::transcript(&mut messages, "native", snapshot);
        assert_eq!(messages[0]["text"], "Earlier turn");
        assert_eq!(messages[1]["text"], "Checking");
        assert_eq!(messages[2]["text"], "spawn");
        assert_eq!(messages[3]["id"], "native:native");
        assert_eq!(messages[3]["agents"].as_array().unwrap().len(), 2);
        assert_eq!(messages[4]["text"], "Found it");
        assert_eq!(messages[5]["text"], "spawn");
        if snapshot["stopConfirmed"] == true {
            assert_eq!(messages[6]["text"], "Done");
            assert_eq!(messages.len(), 7);
        } else {
            assert_eq!(messages.len(), 6);
        }
    }
}

#[test]
fn tools_alone_keep_native_group_at_launch_before_wait_and_separate_result() {
    let s = json!({
        "tools":[
            {"id":"start","name":"spawn"},
            {"id":"inspect","source":{"agentId":"worker","parentAgentId":"root","parentToolCallId":"start"}},
            {"id":"wait","name":"wait"}
        ],
        "result":{"text":"Done"}
    });
    let mut messages = vec![];
    api::transcript(&mut messages, "j", &s);
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[0]["text"], "spawn");
    assert_eq!(messages[1]["role"], "native");
    assert_eq!(messages[2]["text"], "wait");
    assert_eq!(messages[3]["text"], "Done");
}

#[test]
fn native_group_precedes_both_forms_of_final_reply_without_a_journal() {
    let mut s = json!({"state":"succeeded","stopConfirmed":true,"historyPartial":true,
        "agents":[{"agentId":"child","state":"succeeded"}],
        "messages":[{"id":"a","role":"assistant","text":"Starting"}],
        "result":{"text":"Done"}});
    for separate in [true, false] {
        if !separate {
            s["messages"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"b","role":"assistant","text":"Done"}));
            s["result"] = json!({"messageId":"b","text":"Starting\n\nDone"});
        }
        let mut messages = vec![];
        api::transcript(&mut messages, "j", &s);
        assert_eq!(messages[0]["text"], "Starting");
        assert_eq!(messages[1]["role"], "native");
        assert_eq!(messages[2]["text"], "Done");
        assert_eq!(messages[3]["id"], "j:partial");
        assert_eq!(messages.len(), 4);
    }
}

#[test]
fn child_messages_locate_legacy_groups_without_exposing_child_text() {
    let s = json!({"messages":[
        {"id":"a","role":"assistant","text":"Starting"},
        {"id":"b","role":"assistant","text":"Private","source":{"agentId":"worker"}},
        {"id":"b","role":"assistant","text":"Checking"},
        {"id":"c","role":"assistant","text":"Done"}
    ]});
    let mut messages = vec![];
    api::transcript(&mut messages, "job", &s);
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[0]["text"], "Starting");
    assert_eq!(messages[1]["role"], "native");
    assert_eq!(messages[2]["text"], "Checking");
    assert_eq!(messages[3]["text"], "Done");
    assert!(!json!(messages).to_string().contains("Private"));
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
async fn images_follow_their_starts_even_without_tools_or_with_a_truncated_snapshot() {
    let f = Fixture::new().await;
    let agent = f.app.core.agent("owner", &provider_ref()).unwrap();
    let job = "timeline-images";
    for truncated in [false, true] {
        let mut s = blocks(job);
        s["lastSequence"] = json!("8");
        s["cursor"] = json!("8");
        s["tools"] = json!([]);
        s["outputs"] = json!([{"id":SECOND},{"id":FIRST}]);
        if truncated {
            s["coverage"] = json!({"tools":"truncated"});
        }
        recovery::restore(&agent, job, &Value::Null, &mut s)
            .await
            .unwrap();
        assert_eq!(s["timeline"][format!("output:{FIRST}")], 3);
        assert_eq!(s["timeline"][format!("output:{SECOND}")], 5);
        let mut messages = vec![];
        api::transcript(&mut messages, job, &s);
        if truncated {
            assert_eq!(messages.remove(1)["role"], "tool");
        }
        assert_eq!(messages.len(), 5);
        assert_eq!(messages[0]["text"], "Checking");
        assert_eq!(messages[1]["id"], format!("{job}:output:{FIRST}"));
        assert_eq!(messages[2]["text"], "Found it");
        assert_eq!(messages[3]["id"], format!("{job}:output:{SECOND}"));
        assert_eq!(messages[4]["text"], "Done");
    }
    f.app.db.close().await;
}

async fn reopen(f: &Fixture, job: &str, s: &Value, outputs: &[&str]) -> (Value, Value) {
    let path = f.new_chat("Inspect").await;
    let chat = path.rsplit('/').next().unwrap();
    sqlx::query("UPDATE jobs SET id=?,snapshot=?,state='succeeded',binding=? WHERE chat=?")
        .bind(job)
        .bind(s.to_string())
        .bind(json!({"provider":provider_ref()}).to_string())
        .bind(chat)
        .execute(&f.app.db)
        .await
        .unwrap();
    for key in outputs {
        sqlx::query(
            "INSERT INTO outputs(job,id,storage_key,kind,state,name,mime,size,digest)
            VALUES(?,?,?,'image','ready','result.png','image/png',24,'digest')",
        )
        .bind(job)
        .bind(key)
        .bind(id())
        .execute(&f.app.db)
        .await
        .unwrap();
    }
    f.get(&path, "other", StatusCode::NOT_FOUND).await;
    let saved = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            f.get(&path, "owner", StatusCode::OK).await;
            let raw: String = sqlx::query_scalar("SELECT snapshot FROM jobs WHERE id=?")
                .bind(job)
                .fetch_one(&f.app.db)
                .await
                .unwrap();
            let saved = read_json(&raw).unwrap();
            if saved["timeline"] != s["timeline"] || saved["timelineRetryAt"].is_number() {
                break saved;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    (f.get(&path, "owner", StatusCode::OK).await, saved)
}

#[tokio::test]
async fn old_output_rows_join_an_existing_timeline_without_losing_it_on_expiry() {
    let f = Fixture::new().await;
    for job in ["timeline-images", "timeline-expired"] {
        let mut s = blocks(job);
        s["lastSequence"] = json!("8");
        s["cursor"] = json!("8");
        s["tools"] = json!([{"id":"t","name":"read"}]);
        s["timeline"] =
            json!({"message:\"a\"":1,"tool:\"t\"":2,"message:\"b\"":4,"message:\"c\"":8});
        let (history, saved) = reopen(&f, job, &s, &[SECOND, FIRST]).await;
        let messages = history["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 7);
        assert_eq!(messages[1]["text"], "Checking");
        assert_eq!(messages[2]["text"], "read");
        if job == "timeline-images" {
            assert_eq!(messages[3]["output"]["id"], FIRST);
            assert_eq!(messages[4]["text"], "Found it");
            assert_eq!(messages[5]["output"]["id"], SECOND);
            assert_eq!(messages[6]["text"], "Done");
        } else {
            assert_eq!(saved["timeline"], s["timeline"]);
            assert!(saved["timelineRetryAt"].is_number());
            assert_eq!(messages.iter().filter(|m| m["role"] == "output").count(), 2);
        }
    }
    assert!(f.log.lock().await.turns.is_empty());
    f.app.db.close().await;
}

#[tokio::test]
async fn snapshot_only_file_does_not_block_archived_message_and_tool_order() {
    let f = Fixture::new().await;
    let job = "timeline-snapshot-only";
    let (history, mut saved) = reopen(&f, job, &blocks(job), &[FIRST]).await;
    let messages = history["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 25);
    check(&messages[1..24]);
    assert_eq!(messages[24]["output"]["id"], FIRST);
    assert!(saved["timelineRetryAt"].is_null());
    // A full replay established that this file has no event to recover.
    saved["outputs"] = json!([{"id":FIRST}]);
    assert!(!recovery::timeline::needs_backfill(&saved));
    saved["outputs"] = json!([{"id":FIRST},{"id":SECOND}]);
    assert!(recovery::timeline::needs_backfill(&saved));
    f.app.db.close().await;
}

#[tokio::test]
async fn archived_turns_recover_order_on_view_without_restarting_or_replacing_content() {
    let f = Fixture::new().await;
    for job in ["timeline-expired", "timeline-archive"] {
        let s = blocks(job);
        let (data, mut saved) = reopen(&f, job, &s, &[]).await;
        if job == "timeline-archive" {
            check(&data["messages"].as_array().unwrap()[1..]);
        }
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
