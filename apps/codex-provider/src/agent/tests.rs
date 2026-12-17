use super::*;

#[tokio::test]
async fn verifies_provider_operation_owner_and_cleanup_scope() {
    let dir = tempfile::tempdir().unwrap();
    let app = crate::test_app(dir.path(), "http://127.0.0.1:1").await;
    let actor = json!({"provider":{"appId":crate::APP_ID,"installationId":"installation","key":"default"},"operation":"runs.read","runId":"r","userId":"user","principalId":"principal","callerAppId":"haas.harness","callerInstallation":"source"});
    let checked = |actor| verify(&app, actor, "runs.read", &["runs", "r"], digest([]));
    let first = checked(actor.clone()).unwrap();
    for (field, val) in [
        ("runId", json!("other")),
        ("cleanupOnly", json!(true)),
        ("operation", json!("runs.cancel")),
    ] {
        let mut bad = actor.clone();
        bad[field] = val;
        assert!(checked(bad).is_err());
    }
    let mut old = actor.clone();
    old["provider"]["appId"] = json!("hosty.codex-provider");
    assert!(checked(old).is_err());
    let mut other = actor;
    other["callerInstallation"] = json!("reinstalled");
    assert_ne!(checked(other).unwrap().owner, first.owner);
    assert!(operation("GET", &["runs", "id", "stop"]).is_err());
}

#[cfg(unix)]
mod end_to_end {
    use super::*;
    use axum::routing::{get, post};
    use std::{os::unix::fs::PermissionsExt, sync::Arc};
    #[derive(Clone)]
    struct Mock {
        base: String,
        grants: Arc<Mutex<HashMap<String, Value>>>,
        tree: PathBuf,
        workspace_calls: Arc<Mutex<Vec<Value>>>,
    }
    async fn authorize(State(m): State<Mock>, Json(body): Json<Value>) -> Json<Value> {
        let token = id();
        let reply = json!({"token":token,"provider":body["provider"],"baseUrl":m.base,"expiresAt":"2099-01-01T00:00:00Z"});
        m.grants.lock().await.insert(token, body);
        Json(reply)
    }
    async fn introspect(State(m): State<Mock>, Json(body): Json<Value>) -> Json<Value> {
        let g = m.grants.lock().await;
        let request = &g[body["token"].as_str().unwrap()];
        for key in ["path", "bodyHash", "method", "operation"] {
            assert_eq!(request[key], body[key]);
        }
        Json(
            json!({"provider":request["provider"],"operation":request["operation"],"userId":"1","principalId":"admin","callerAppId":"haas.harness","callerInstallation":"test","sessionId":request["sessionId"],"runId":request["runId"],"admissionRef":"private"}),
        )
    }
    async fn workspace(State(m): State<Mock>, Json(body): Json<Value>) -> Json<Value> {
        assert_eq!(body["admissionRef"], "private");
        m.workspace_calls.lock().await.push(body.clone());
        let input = &body["input"];
        match body["operation"].as_str().unwrap() {
            "resolve" => {
                assert_eq!(input["expectedRevision"], 7);
                Json(
                    json!({"id":input["workspaceId"],"revision":7,"path":m.tree,"stopRequested":false}),
                )
            }
            "lease" | "activity" => {
                uuid(input["leaseId"].as_str().unwrap()).unwrap();
                assert!(input.get("path").is_none());
                Json(json!({"id":input["workspaceId"],"revision":8,"path":m.tree,
                    "leaseId":input["leaseId"],"stopRequested":body["operation"]=="activity","state":"running"}))
            }
            "release_all" => Json(json!({"id":"private","state":"released"})),
            _ => panic!("unexpected workspace operation"),
        }
    }
    async fn wait(agent: &hosty_app::Agent, run: &str, done: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..200 {
            let s = agent.run(run).await.unwrap();
            if done(&s) {
                return s;
            }
            assert_ne!(s["phase"], "terminal", "{s}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("run did not reach expected state")
    }
    async fn reap_after_exit(app: &App, agent: &hosty_app::Agent, run: &str) -> Value {
        for _ in 0..200 {
            journal::reap(app).await.unwrap();
            let snapshot = agent.run(run).await.unwrap();
            if snapshot["stopConfirmed"] == true {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("native process did not exit")
    }
    #[tokio::test]
    async fn real_sdk_session_stream_controls_replay_and_resume() {
        let dir = tempfile::tempdir().unwrap();
        let tree = tempfile::tempdir().unwrap();
        let workspace_calls = Arc::new(Mutex::new(Vec::new()));
        let fs = dir.path();
        let cli = fs.join("fake-codex");
        std::fs::write(&cli,r#"#!/bin/sh
set -eu
read -r init
echo '{"id":1,"result":{}}'
read -r initialized
read -r login
echo '{"id":2,"result":{"type":"apiKey"}}'
read -r thread
echo '{"id":3,"result":{"thread":{"id":"private-thread"}}}'
read -r turn
case "$turn" in
 *'worktree-resume'*)
    test -n "$HAAS_WORKTREE_TOKEN"
    case "$*" in
     *"$HAAS_WORKTREE_TOKEN"*) exit 35;;
     *'mcp_servers={harness_worktree={url="http://127.0.0.1:'*'/mcp",bearer_token_env_var="HAAS_WORKTREE_TOKEN"'*) ;;
     *) exit 36;;
    esac
    case "$thread" in
     *'host-path-must-not-leak'*|*"$HAAS_WORKTREE_TOKEN"*) exit 37;;
     *'harness_worktree.exec'*) ;;
     *) exit 38;;
    esac
    case "$PWD" in *'/turn-'*) ;; *) exit 39;; esac
    ;;
 *)
    test -z "${HAAS_WORKTREE_TOKEN+x}"
    case "$*" in *'harness_worktree'*) exit 40;; esac
    ;;
esac
case "$turn" in
 *'worktree-resume-denied'*)
    printf '%s\n%s\n' "$HAAS_WORKTREE_TOKEN" "$*" > "${0%/*}/test-endpoint"
    echo '{"id":4,"result":{"turn":{"id":"active"}}}'
    read -r interrupt
    case "$interrupt" in *'turn/interrupt'*) ;; *) exit 41;; esac
    echo '{"method":"turn/completed","params":{"threadId":"private-thread","turn":{"id":"active","status":"interrupted"}}}'
    exit 0;;
 *'lost-ack'*) exit 0;;
 *'cancel-during-start'*) : > "${0%/*}/waiting-for-ack"; read -r unexpected; exit 33;;
esac
echo '{"id":4,"result":{"turn":{"id":"active"}}}'
case "$thread" in
 *'thread/start'*)
    echo '{"method":"item/completed","params":{"threadId":"private-thread","turnId":"active","item":{"id":"async","delivery":"async","type":"agentMessage","questions":[{"title":"Choose","options":["Yes","No"]}]}}}'
    read -r steer
    case "$steer" in *'turn/steer'*'extra'*) ;; *) exit 30;; esac
    echo '{"id":5,"result":{"turnId":"active"}}'
    read -r answer
    case "$answer" in *'turn/steer'*'Yes'*) ;; *) exit 31;; esac
    echo '{"id":6,"result":{"turnId":"active"}}'
    ;;
 *'thread/resume'*'private-thread'*)
    case "$turn" in *'withdraw-and-steer'*)
      echo '{"id":42,"method":"item/tool/call","params":{"threadId":"private-thread","turnId":"active","tool":"subagent_spawn","arguments":{},"callId":"revoked"}}'
      echo '{"method":"serverRequest/resolved","params":{"requestId":42,"threadId":"private-thread"}}'
      echo '{"method":"item/completed","params":{"threadId":"private-thread","turnId":"active","item":{"id":"ask","delivery":"async","type":"agentMessage","questions":[{"title":"Choose","options":["Yes","No"]}]}}}'
      read -r answer
      case "$answer" in *'turn/steer'*'Yes'*) ;; *) exit 34;; esac
      # Finish without acknowledging the steer.
    ;; esac
    ;;
 *) exit 32;;
esac
echo '{"method":"item/agentMessage/delta","params":{"threadId":"private-thread","turnId":"active","itemId":"out","delta":"Hi"}}'
echo '{"method":"item/completed","params":{"threadId":"private-thread","turnId":"active","item":{"id":"out","type":"agentMessage","text":"Hi!"}}}'
echo '{"method":"turn/completed","params":{"threadId":"private-thread","turn":{"id":"active","status":"completed"}}}'
"#).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", socket.local_addr().unwrap());
        let mut app = crate::test_app(fs, &origin).await;
        app.codex = cli;
        let conn = id();
        sqlx::query("INSERT INTO accounts(id,name,revision,auth,agent,stt,tts,status) VALUES(?,'Test',1,'api',1,0,0,'ready')").bind(&conn).execute(&app.db).await.unwrap();
        let router = Router::new()
            .route(
                "/api/internal/apps/haas.harness/agent/authorize",
                post(authorize),
            )
            .route(
                "/api/internal/apps/haas.codex-provider/agent/introspect",
                post(introspect),
            )
            .route(
                "/api/internal/apps/haas.codex-provider/agent/admit",
                post(async || Json(json!({"ceiling":{"workflow":{"tools":["subagent_spawn"]}}}))),
            )
            .route(
                "/api/internal/apps/haas.codex-provider/agent/workspace",
                post(workspace),
            )
            .route(
                "/api/internal/apps/haas.codex-provider/secrets/{key}",
                get(async || Json(json!({"value":"test-only"}))),
            )
            .with_state(Mock {
                base: format!("{origin}/api/agent/v2"),
                grants: Arc::default(),
                tree: tree.path().to_owned(),
                workspace_calls: workspace_calls.clone(),
            })
            .merge(crate::routes(app.clone()));
        let server = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
        let client = hosty_app::Client::new(&origin, "haas.harness", "test").unwrap();
        let agent = client
            .agent(
                "test-user",
                &json!({"appId":crate::APP_ID,"installationId":"installation","key":"default"}),
            )
            .unwrap();
        let sid = id();
        let run = id();
        let cfg = json!({"configuration":{"connection":{"id":conn,"revision":"1"}}});
        let session = agent.create_session(&sid, &cfg).await.unwrap();
        let input = json!({"expectedSessionRevision":session["revision"],"configurationRevision":"1","continuation":"start","input":{"text":"test"},"selection":{"model":"astra"}});
        let queued = agent.start_run(&sid, &run, &input).await.unwrap();
        let active = wait(&agent, &run, |s| !array(&s["pending"]).is_empty()).await;
        assert_eq!(active["liveInput"], true);
        assert!(agent.start_run(&sid, &id(), &input).await.is_err());
        let steer = json!({"expectedGeneration":queued["generation"],"expectedRevision":queued["revision"],"requestId":id(),"command":"steer","text":"extra"});
        let receipt = agent.control(&run, &steer).await.unwrap();
        assert_eq!(receipt["state"], "applied");
        let question = &active["pending"][0];
        let decision = json!({"expectedGeneration":active["generation"],"expectedRevision":active["revision"],"decisionId":question["id"],"decisionRevision":question["revision"],"requestId":id(),"response":{"kind":"question","answers":{"q1":"option-0"}}});
        assert_eq!(
            agent.respond(&run, &decision).await.unwrap()["state"],
            "applied"
        );
        let final_run = wait(&agent, &run, |s| s["phase"] == "terminal").await;
        assert_eq!(final_run["state"], "succeeded");
        assert_eq!(final_run["result"]["text"], "Hi!");
        assert_eq!(final_run["pending"], json!([]));
        assert_eq!(agent.control(&run, &steer).await.unwrap(), receipt);
        assert_eq!(
            agent.start_run(&sid, &run, &input).await.unwrap(),
            final_run
        );
        let history = agent
            .events(&run, Some("0"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(history.matches("\"type\":\"message.completed\"").count(), 1);
        assert!(history.contains("event: agent"));
        for line in history
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
        {
            let event: Value = serde_json::from_str(line).unwrap();
            if event["type"] == "run.updated" {
                assert_eq!(event["data"]["snapshot"]["lastSequence"], event["sequence"]);
                assert_eq!(event["data"]["snapshot"]["revision"], event["revision"]);
            }
            if event["type"] == "decision.requested" {
                assert_eq!(event["data"]["decisionId"], question["id"]);
            }
        }
        assert!(!history.contains("private-thread"));
        let session = agent.session(&sid).await.unwrap();
        assert_eq!(session["nativeState"], "available");
        let mut resume = input;
        resume["continuation"] = json!("resume");
        resume["expectedSessionRevision"] = session["revision"].clone();
        let second = id();
        let tree_id = "b".repeat(64);
        resume["resources"] = json!([{"kind":"worktree","id":tree_id,"revision":"7"}]);
        resume["context"] = json!([{"id":"workspace","text":"host-path-must-not-leak"}]);
        resume["input"]["text"] = json!("worktree-resume");
        agent.start_run(&sid, &second, &resume).await.unwrap();
        let end = wait(&agent, &second, |s| s["phase"] == "terminal").await;
        assert_eq!(end["state"], "succeeded");
        assert_eq!(end["writerScopeClosed"], true);
        {
            let calls = workspace_calls.lock().await;
            assert_eq!(calls[0]["operation"], "resolve");
            assert_eq!(calls[0]["input"]["workspaceId"], tree_id);
            assert_eq!(calls[1]["operation"], "lease");
            assert_eq!(calls[1]["input"]["workspaceId"], tree_id);
            let release = calls.last().unwrap();
            assert_eq!(release["operation"], "release_all");
            assert_eq!(release["input"]["generation"], end["generation"]);
            assert_eq!(release["input"]["writerScopeClosed"], true);
            uuid(release["input"]["requestId"].as_str().unwrap()).unwrap();
        }
        // Core accepts the lease but withdraws it at the first command.
        // The native CLI must be interrupted without claiming a write.
        let denied = id();
        resume["expectedSessionRevision"] = agent.session(&sid).await.unwrap()["revision"].clone();
        resume["input"]["text"] = json!("worktree-resume-denied");
        agent.start_run(&sid, &denied, &resume).await.unwrap();
        wait(&agent, &denied, |s| s["phase"] == "executing").await;
        let info = std::fs::read_to_string(fs.join("test-endpoint")).unwrap();
        let (token, args) = info.split_once('\n').unwrap();
        let port = args
            .split_once("http://127.0.0.1:")
            .unwrap()
            .1
            .split_once("/mcp")
            .unwrap()
            .0
            .parse::<u16>()
            .unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let _ = client.post(format!("http://127.0.0.1:{port}/mcp")).bearer_auth(token)
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"exec","arguments":{"script":"pwd"}}}))
            .send().await;
        let rejected = wait(&agent, &denied, |s| s["phase"] == "terminal").await;
        assert_eq!(rejected["result"]["error"]["code"], "worktree_unavailable");
        assert_eq!(rejected["effects"]["certainty"], "known");
        assert_eq!(rejected["writerScopeClosed"], true);
        resume.as_object_mut().unwrap().remove("resources");
        resume.as_object_mut().unwrap().remove("context");
        let third = id();
        resume["expectedSessionRevision"] = agent.session(&sid).await.unwrap()["revision"].clone();
        resume["input"]["text"] = json!("withdraw-and-steer");
        agent.start_run(&sid, &third, &resume).await.unwrap();
        let ask = wait(&agent, &third, |s| {
            array(&s["pending"]).iter().any(|q| q["kind"] == "question")
        })
        .await;
        assert_eq!(array(&ask["pending"]).len(), 1);
        assert_eq!(ask["liveInput"], true);
        let mut reply = json!({"expectedGeneration":ask["generation"],"expectedRevision":ask["revision"],"requestId":id(),
            "decisionId":ask["pending"][0]["id"],"decisionRevision":ask["pending"][0]["revision"],"response":decision["response"]});
        let receipt = agent.respond(&third, &reply).await.unwrap();
        assert_eq!(receipt["state"], "unknown");
        let finished = wait(&agent, &third, |s| s["phase"] == "terminal").await;
        assert_eq!(finished["pending"], json!([]));
        assert_eq!(agent.respond(&third, &reply).await.unwrap(), receipt);
        reply["requestId"] = json!(id());
        reply["expectedRevision"] = finished["revision"].clone();
        assert!(agent.respond(&third, &reply).await.is_err());
        let cancelled = id();
        let cancel = json!({"requestId":id(),"fenceIfNotAdmitted":{"sessionId":sid,"startDigest":digest(resume.to_string())}});
        let stopped = agent.cancel(&cancelled, &cancel).await.unwrap();
        assert_eq!(stopped, agent.cancel(&cancelled, &cancel).await.unwrap());
        let late = agent.start_run(&sid, &cancelled, &resume).await.unwrap();
        assert_eq!(late["state"], "cancelled");
        assert_eq!(late["stopConfirmed"], true);
        sqlx::query("UPDATE runs SET terminal=0,process_id=? WHERE id=?")
            .bind(std::process::id())
            .bind(&cancelled)
            .execute(&app.db)
            .await
            .unwrap();
        journal::recover(&app).await.unwrap();
        let interrupted = agent.run(&cancelled).await.unwrap();
        assert_eq!(interrupted["stopConfirmed"], false);
        assert_eq!(interrupted["state"], "unknown");
        sqlx::query("UPDATE runs SET process_id=NULL WHERE id=?")
            .bind(&cancelled)
            .execute(&app.db)
            .await
            .unwrap();
        journal::reap(&app).await.unwrap();
        let failed = agent.run(&cancelled).await.unwrap();
        assert_eq!(failed["stopConfirmed"], true);
        assert_eq!(failed["state"], "failed");
        assert_eq!(failed["effects"]["certainty"], "unknown");
        let session = agent.session(&sid).await.unwrap();
        resume["expectedSessionRevision"] = session["revision"].clone();
        resume["input"]["text"] = json!("lost-ack");
        let lost = id();
        agent.start_run(&sid, &lost, &resume).await.unwrap();
        let unknown = wait(&agent, &lost, |s| s["phase"] == "interrupted").await;
        assert_eq!(unknown["state"], "unknown");
        assert_eq!(unknown["effects"]["certainty"], "unknown");
        assert_eq!(unknown["stopConfirmed"], false);
        assert_eq!(
            agent.start_run(&sid, &lost, &resume).await.unwrap(),
            unknown
        );
        let closed = reap_after_exit(&app, &agent, &lost).await;
        assert_eq!(closed["deliveryOutcome"], "unknown");
        assert_eq!(closed["stopConfirmed"], true);
        assert_eq!(closed["effects"]["certainty"], "unknown");
        assert_eq!(closed["result"]["error"]["retryable"], false);
        let raced = id();
        resume["expectedSessionRevision"] = agent.session(&sid).await.unwrap()["revision"].clone();
        resume["input"]["text"] = json!("cancel-during-start");
        let starting = agent.start_run(&sid, &raced, &resume).await.unwrap();
        wait(&agent, &raced, |_| fs.join("waiting-for-ack").exists()).await;
        let stop = json!({"requestId":id(),"expectedGeneration":starting["generation"]});
        agent.cancel(&raced, &stop).await.unwrap();
        let pending = wait(&agent, &raced, |s| s["phase"] == "interrupted").await;
        assert_eq!(pending["state"], "unknown");
        assert_eq!(pending["stopConfirmed"], false);
        assert_eq!(pending["effects"]["certainty"], "unknown");
        let after_exit = reap_after_exit(&app, &agent, &raced).await;
        assert_eq!(after_exit["deliveryOutcome"], "unknown");
        assert_eq!(after_exit["result"]["error"]["retryable"], false);
        let mut concurrent = end.clone();
        journal::effect(&app, &mut concurrent, "unconfirmed", true)
            .await
            .unwrap();
        journal::effect(&app, &mut concurrent, "confirmed", true)
            .await
            .unwrap();
        journal::effect(&app, &mut concurrent, "confirmed", false)
            .await
            .unwrap();
        assert_eq!(
            agent.run(&second).await.unwrap()["effects"]["unresolvedCallIds"],
            json!(["unconfirmed"])
        );
        journal::finish(&app, &mut concurrent, "succeeded")
            .await
            .unwrap();
        let interrupted = agent.run(&second).await.unwrap();
        assert_eq!(interrupted["state"], "failed");
        assert_eq!(
            interrupted["result"]["error"]["code"],
            "tool_outcome_unknown"
        );
        assert_eq!(interrupted["effects"]["certainty"], "unknown");
        assert_eq!(interrupted["writerScopeClosed"], false);
        server.abort();
    }
}
