use super::*;
use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use sqlx::{SqlitePool, sqlite::SqlitePoolOptions};
use std::{collections::VecDeque, path::PathBuf, sync::Arc};
use tokio::sync::{Mutex, oneshot};

#[derive(Default)]
struct Fixture {
    requests: Mutex<Vec<Value>>,
    frames: Mutex<VecDeque<String>>,
}

async fn mock(frames: Vec<String>) -> (Config, Arc<Fixture>) {
    let fixture = Arc::new(Fixture {
        frames: Mutex::new(frames.into()),
        ..Fixture::default()
    });
    let router = Router::new()
        .route("/api/tags",get(async ||Json(json!({"models":[
            {"name":"demo:latest"},{"name":"skip:cloud"},{"name":"remote","remote_host":"https://cloud.invalid"},
            {"name":"no-tools"},{"name":"remote-show"}
        ]}))))
        .route("/api/show",post(async |Json(body):Json<Value>| {
            let mut data = json!({"capabilities":["completion","tools","vision"],
                "model_info":{"demo.context_length":65536},"thinking":{"values":[true,false],"default":false}});
            if body["model"]=="no-tools" {data["capabilities"]=json!(["completion"]);}
            if body["model"]=="remote-show" {data["remote_model"]=json!("remote");}
            Json(data)
        }))
        .route("/api/chat",post(async |State(f):State<Arc<Fixture>>, Json(body):Json<Value>| {
            f.requests.lock().await.push(body);
            let frames=f.frames.lock().await.pop_front();
            match frames {
                Some(frames) => frames,
                None => std::future::pending().await,
            }
        }))
        .with_state(fixture.clone());
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
    (
        Config {
            home: PathBuf::new(),
            cwd: PathBuf::new(),
            executable: PathBuf::new(),
            endpoint,
            auth: "none".into(),
            api_key: None,
        },
        fixture,
    )
}

async fn db() -> SqlitePool {
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../../../providers/agent/schema.sql"))
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO sessions(id,owner,digest,configuration,skills) VALUES('s','owner','d','{}','[]')")
        .execute(&db).await.unwrap();
    db
}

async fn turn(db: &SqlitePool, thread: Option<String>) -> Turn {
    let run = id();
    sqlx::query("UPDATE runs SET terminal=1")
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO runs(id,owner,session,account,admission,digest,snapshot) VALUES(?,'owner','s','a','private','d','{}')")
        .bind(&run).execute(db).await.unwrap();
    Turn {
        approval: crate::accounts::ApprovalMode::User,
        native_tools: true,
        roots: vec![],
        model: "demo:latest".into(),
        effort: Some("true".into()),
        thread,
        text: "Inspect".into(),
        instructions: "Use authorized tools".into(),
        images: vec![],
        tracking: Some((db.clone(), run)),
        tools: vec![json!({"name":"lookup","description":"Lookup",
          "inputSchema":{"type":"object","properties":{}}})],
    }
}

fn call_frame(name: &str, args: Value) -> String {
    json!({"message":{"role":"assistant","content":"","tool_calls":[
        {"function":{"name":name,"arguments":args}}]},"done":true,"done_reason":"stop"})
    .to_string()
}

fn final_frame() -> String {
    let a = json!({"model":"demo:latest","message":{"content":"Привет","thinking":"private thought"},"done":false});
    let b = json!({"message":{"content":"!"},"done":true,"prompt_eval_count":17,"eval_count":2});
    format!("{a}\r\n{b}")
}

async fn reply(tx: &mpsc::Sender<Command>, id: Value, result: Value) -> Result<()> {
    let (reply, rx) = oneshot::channel();
    tx.send(Command::Respond { id, result, reply })
        .await
        .unwrap();
    rx.await.unwrap()
}

#[tokio::test]
async fn local_catalog_streaming_tools_images_and_resume() {
    let (config, fixture) = mock(vec![
        call_frame("lookup", json!({})),
        final_frame(),
        final_frame(),
    ])
    .await;
    let catalog = models(config.clone()).await.unwrap();
    assert_eq!(catalog["defaultModel"], "demo:latest");
    assert_eq!(
        catalog["models"][0]["reasoningEfforts"],
        json!(["true", "false"])
    );
    assert_eq!(catalog["models"][0]["defaultReasoningEffort"], "false");
    assert_eq!(catalog["models"].as_array().unwrap().len(), 3);
    for unavailable in catalog["models"].as_array().unwrap().iter().skip(1) {
        assert!(unavailable["unavailableReason"].is_string());
    }
    let db = db().await;
    let temp = tempfile::tempdir().unwrap();
    let image = temp.path().join("input.png");
    std::fs::write(&image, b"fixture").unwrap();
    let mut first = turn(&db, None).await;
    first.images.push(image);
    let (tx, rx) = mpsc::channel(8);
    let (events, mut out) = mpsc::channel(32);
    let task = tokio::spawn(run(config.clone(), first, rx, events));
    let mut thread = None;
    let mut delta = String::new();
    let mut completions = 0;
    while let Some(event) = out.recv().await {
        assert!(!event.to_string().contains("private thought"));
        let data = &event["data"];
        match event["type"].as_str().unwrap() {
            "session.bound" => thread = Some(data["threadId"].as_str().unwrap().to_owned()),
            "request" => {
                assert_eq!(data["method"], "item/tool/call");
                assert_eq!(data["params"]["tool"], "lookup");
                assert!(data["params"]["callId"].is_string());
                assert!(reply(&tx, json!("wrong"), json!({})).await.is_err());
                reply(
                    &tx,
                    data["id"].clone(),
                    json!({"success":true,"leasedRoots":[temp.path()],
                    "contentItems":[{"type":"inputText","text":"confirmed"}]}),
                )
                .await
                .unwrap();
            }
            "message.delta" => delta.push_str(data["text"].as_str().unwrap()),
            "message.completed" => {
                completions += 1;
                assert_eq!(data["text"], "Привет!");
            }
            "context.updated" => assert_eq!(data["usage"]["usedTokens"], 17),
            "turn.completed" => assert_eq!(data["status"], "succeeded"),
            _ => (),
        }
    }
    task.await.unwrap().unwrap();
    assert_eq!(delta, "Привет!");
    assert_eq!(completions, 1);
    let second = turn(&db, thread).await;
    let (_tx, rx) = mpsc::channel(8);
    let (events, _out) = mpsc::channel(32);
    run(config, second, rx, events).await.unwrap();
    let requests = fixture.requests.lock().await;
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0]["think"], true);
    assert_eq!(requests[0]["options"]["num_ctx"], 32768);
    assert_eq!(requests[0]["options"]["num_predict"], 4096);
    assert_eq!(requests[0]["messages"][1]["images"][0], "Zml4dHVyZQ==");
    assert_eq!(requests[1]["messages"][3]["role"], "tool");
    assert_eq!(requests[1]["messages"][3]["tool_name"], "lookup");
    assert!(
        requests[1]["messages"][3]["content"]
            .as_str()
            .unwrap()
            .contains("confirmed")
    );
    assert!(!requests[1].to_string().contains("leasedRoots"));
    assert!(requests[1]["tools"].to_string().contains("read_file"));
    assert!(!requests[2]["tools"].to_string().contains("read_file"));
    assert!(requests[2]["messages"].to_string().contains("Привет!"));
    assert!(!requests[2].to_string().contains("private thought"));
    assert!(!requests[2].to_string().contains("Zml4dHVyZQ=="));
}

#[tokio::test]
async fn large_tool_output_fits_a_smaller_context_without_losing_the_stored_receipt() {
    let (config, fixture) = mock(vec![final_frame()]).await;
    let server = client::Server::new(&config).unwrap();
    let mut model = server.model("demo:latest").await.unwrap();
    model.context = 8192;
    let db = db().await;
    let turn = turn(&db, None).await;
    let mut history = history::History::open(&turn).await.unwrap();
    history.user("Inspect", 0);
    let call = json!({"id":"t","function":{"name":"lookup","arguments":{}}});
    history
        .record(json!({"role":"assistant","content":"","tool_calls":[call]}))
        .await
        .unwrap();
    let original = json!({"status":"completed","output":format!("first{}last","Я".repeat(12_000)),"truncated":false}).to_string();
    history
        .record(tools::receipt(&call, original.clone()))
        .await
        .unwrap();
    let messages = history
        .context(&server, &model, "Instructions", &[], &[])
        .await
        .unwrap();
    server
        .chat(&model, None, &messages, &[], None)
        .await
        .unwrap();
    let requests = fixture.requests.lock().await;
    assert_eq!(requests.len(), 1);
    let message = &requests[0]["messages"][3];
    assert_eq!(message["tool_call_id"], "t");
    let payload: Value = serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
    assert_eq!(payload["status"], "completed");
    assert_eq!(payload["truncated"], true);
    let output = payload["output"].as_str().unwrap();
    assert!(output.starts_with("first") && output.ends_with("last"));
    let stored: String = sqlx::query_scalar("SELECT messages FROM ollama_history")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&stored).unwrap()[2]["content"],
        original
    );
}

#[tokio::test]
async fn partial_streams_and_data_after_done_never_invoke_tools() {
    let valid = call_frame("lookup", json!({}));
    for frames in [
        valid.replace("\"done\":true", "\"done\":false"),
        format!("{valid}\n{valid}"),
        valid.replace("\"stop\"", "\"length\""),
    ] {
        let (config, _) = mock(vec![frames]).await;
        let (_tx, rx) = mpsc::channel(8);
        let (events, mut out) = mpsc::channel(32);
        assert!(
            run(config, turn(&db().await, None).await, rx, events)
                .await
                .is_err()
        );
        while let Some(event) = out.recv().await {
            assert_ne!(event["type"], "request");
        }
    }
}

#[tokio::test]
async fn cancellation_interrupts_an_http_wait_without_tool_execution() {
    let (config, fixture) = mock(vec![]).await;
    let (tx, rx) = mpsc::channel(8);
    let (events, mut out) = mpsc::channel(32);
    let task = tokio::spawn(run(config, turn(&db().await, None).await, rx, events));
    timeout(Duration::from_secs(3), async {
        while fixture.requests.lock().await.is_empty() {
            tokio::task::yield_now().await;
        }
        tx.send(Command::Cancel).await.unwrap();
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
    let mut cancelled = false;
    while let Some(event) = out.recv().await {
        cancelled |= event["type"] == "turn.completed" && event["data"]["status"] == "cancelled";
    }
    assert!(cancelled);
}

#[tokio::test]
async fn interrupted_call_requires_reconciliation_and_is_never_replayed() {
    let (config, fixture) = mock(vec![call_frame("lookup", json!({})), final_frame()]).await;
    let db = db().await;
    let (tx, rx) = mpsc::channel(8);
    let (events, mut out) = mpsc::channel(32);
    let first = tokio::spawn(run(config.clone(), turn(&db, None).await, rx, events));
    let mut thread = None;
    while let Some(event) = out.recv().await {
        if event["type"] == "session.bound" {
            thread = event["data"]["threadId"].as_str().map(str::to_owned);
        }
        if event["type"] == "request" {
            tx.send(Command::Cancel).await.unwrap();
        }
    }
    first.await.unwrap().unwrap();
    let (tx, rx) = mpsc::channel(8);
    let (events, mut out) = mpsc::channel(32);
    let second = tokio::spawn(run(config, turn(&db, thread).await, rx, events));
    let mut requests = 0;
    while let Some(event) = out.recv().await {
        if event["type"] == "request" {
            requests += 1;
            let data = &event["data"];
            assert_eq!(data["method"], "item/tool/requestUserInput");
            let label = &data["params"]["questions"][0]["options"][0]["label"];
            reply(
                &tx,
                data["id"].clone(),
                json!({"answers":{"q1":{"answers":[label]}}}),
            )
            .await
            .unwrap();
        }
    }
    second.await.unwrap().unwrap();
    assert_eq!(requests, 1);
    let history = fixture.requests.lock().await;
    assert_eq!(history.len(), 2);
    assert!(history[1]["messages"].to_string().contains("Do not retry"));
}

#[tokio::test]
async fn discovery_is_bounded_and_unlisted_tools_do_not_reach_the_runtime() {
    let (config, fixture) = mock(vec![
        call_frame("lookup", json!({})),
        call_frame("discover_tools", json!({"query":"lookup"})),
        call_frame("lookup", json!({})),
        final_frame(),
    ])
    .await;
    let mut turn = turn(&db().await, None).await;
    for n in 0..10 {
        turn.tools.push(json!({"name":format!("other_{n}"),"description":"Another tool","inputSchema":{"type":"object"}}));
    }
    let (tx, rx) = mpsc::channel(8);
    let (events, mut out) = mpsc::channel(32);
    let task = tokio::spawn(run(config, turn, rx, events));
    let mut dispatched = 0;
    while let Some(event) = out.recv().await {
        if event["type"] == "request" {
            dispatched += 1;
            let data = &event["data"];
            assert_eq!(data["params"]["tool"], "lookup");
            reply(
                &tx,
                data["id"].clone(),
                json!({"success":true,"contentItems":[]}),
            )
            .await
            .unwrap();
        }
    }
    task.await.unwrap().unwrap();
    assert_eq!(dispatched, 1);
    let requests = fixture.requests.lock().await;
    assert!(!requests[0]["tools"].to_string().contains("lookup"));
    assert!(requests[2]["tools"].to_string().contains("lookup"));
    assert!(!requests[2]["tools"].to_string().contains("other_"));
}

#[tokio::test]
async fn patch_requires_explicit_consent_for_each_file() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    let args = json!({"path":"dummy.txt","old_text":"","new_text":"approved"});
    let (config, fixture) = mock(vec![
        call_frame("apply_patch", args.clone()),
        call_frame("apply_patch", args.clone()),
        call_frame("apply_patch", args),
        final_frame(),
    ])
    .await;
    let mut turn = turn(&db().await, None).await;
    turn.roots = vec![base.clone()];
    let (tx, rx) = mpsc::channel(8);
    let (events, mut out) = mpsc::channel(32);
    let task = tokio::spawn(run(config, turn, rx, events));
    let mut approvals = 0;
    let mut lease_checks = 0;
    while let Some(event) = out.recv().await {
        if event["type"] == "request" {
            let data = &event["data"];
            if data["method"] == "item/permissions/requestApproval" {
                lease_checks += 1;
                let expected = json!({"fileSystem":{"write":[base]}});
                assert_eq!(data["params"]["permissions"], expected);
                let grant = if lease_checks == 1 {
                    json!({})
                } else {
                    expected
                };
                reply(
                    &tx,
                    data["id"].clone(),
                    json!({"scope":"turn","permissions":grant}),
                )
                .await
                .unwrap();
                continue;
            }
            approvals += 1;
            assert_eq!(data["method"], "item/fileChange/requestApproval");
            assert_eq!(data["params"]["grantRoot"], json!(base.join("dummy.txt")));
            assert!(!base.join("dummy.txt").exists());
            reply(
                &tx,
                data["id"].clone(),
                json!({"decision":if approvals==1{"decline"}else{"accept"}}),
            )
            .await
            .unwrap();
        }
    }
    task.await.unwrap().unwrap();
    assert_eq!(approvals, 3);
    assert_eq!(lease_checks, 2);
    assert_eq!(
        std::fs::read_to_string(base.join("dummy.txt")).unwrap(),
        "approved"
    );
    assert!(
        !fixture.requests.lock().await[0]["tools"]
            .to_string()
            .contains("run_command")
    );
}
