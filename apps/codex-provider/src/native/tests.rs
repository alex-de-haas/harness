use super::*;

#[test]
fn asynchronous_questions_are_not_repeated_as_chat_messages() {
    let mut p = project::Projection::default();
    let item = json!({"threadId":"t","turnId":"x","item":{"id":"a","type":"agentMessage","delivery":"async",
        "text":"Which?","questions":[{"title":"Which?","options":["A","B"]}]}});
    let observed = p.observe("item/completed", &item, ".".as_ref());
    assert_eq!(observed.len(), 1);
    assert_eq!(
        observed[0]["data"]["method"],
        "item/tool/requestUserInputAsync"
    );
    let q = &observed[0]["data"]["params"]["questions"][0];
    assert_eq!(q["question"], "Which?");
    assert_eq!(q["options"][1]["label"], "B");
    assert!(p.observe("item/completed", &item, ".".as_ref()).is_empty());
}

#[test]
fn child_response_keeps_first_identity_and_markdown() {
    let mut p = project::Projection::default();
    let spawn = json!({"threadId":"t","turnId":"x","item":{"id":"a","type":"collabAgentToolCall",
        "tool":"spawnAgent","senderThreadId":"t","status":"completed","receiverThreadIds":["other"],"prompt":"Test"}});
    let initial = p.observe("item/completed", &spawn, ".".as_ref());
    let wait = json!({"threadId":"t","turnId":"x","item":{"id":"b","type":"collabAgentToolCall",
        "tool":"wait","senderThreadId":"t","status":"completed",
        "agentsStates":{"other":{"status":"completed","message":"**Reviewed**"}}}});
    let completed = p.observe("item/completed", &wait, ".".as_ref());
    let event = completed.last().unwrap();
    assert_eq!(event["source"], initial.last().unwrap()["source"]);
    assert_eq!(event["data"]["agent"]["response"], "**Reviewed**");
    assert_eq!(event["data"]["agent"]["state"], "succeeded");
}

#[cfg(unix)]
mod process {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn fake(script: &str) -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("codex");
        let body = r#"#!/bin/sh
set -eu
[ "$1" = "app-server" ]
[ -z "${OPENAI_API_KEY-}" ]
[ -z "${HOSTY_APP_TOKEN-}" ]
[ "$HOME" = "$CODEX_HOME" ]
[ "$PWD" = "$HOME" ]
expect() {
    IFS= read -r line
    case "$line" in
        *"$1"*) ;;
        *) exit 31 ;;
    esac
}
expect '"method":"initialize"'
echo '{"id":1,"result":{"userAgent":"fake"}}'
expect '"method":"initialized"'
"#;
        fs::write(&executable, format!("{body}\n{script}\n")).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let home = dir.path().canonicalize().unwrap();
        (
            dir,
            Config {
                codex: executable,
                cwd: home.clone(),
                home,
                api_key: None,
            },
        )
    }

    fn turn() -> Turn {
        Turn {
            native_tools: true,
            approval: ApprovalMode::User,
            roots: vec![],
            tracking: None,
            thread: None,
            model: "astra".into(),
            effort: Some("high".into()),
            text: "test".into(),
            instructions: "instructions".into(),
            images: vec![],
            tools: vec![json!({"name":"lookup","inputSchema":{"type":"object"}})],
        }
    }

    #[tokio::test]
    async fn catalog_pages_and_ephemeral_api_key() {
        let (_dir, mut config) = fake(
            r#"
case "$*" in *ephemeral*) ;; *) exit 30 ;; esac
expect '"method":"account/login/start"'
echo '{"id":2,"result":{"type":"apiKey"}}'
expect '"method":"model/list"'
echo '{"id":3,"result":{"data":[{"model":"a"},{"model":"b","hidden":true}],"nextCursor":"page2"}}'
expect '"cursor":"page2"'
echo '{"id":4,"result":{"data":[{"model":"c","isDefault":true,"supportedReasoningEfforts":[{"reasoningEffort":"high"}]}]}}'
"#,
        );
        config.api_key = Some("test-only".into());
        let catalog = models(config).await.unwrap();
        assert_eq!(catalog["defaultModel"], "c");
        assert_eq!(catalog["models"].as_array().unwrap().len(), 2);
        assert_eq!(catalog["models"][1]["reasoningEfforts"], json!(["high"]));
    }

    #[tokio::test]
    async fn only_current_child_turn_reaches_workspace_and_command_approvals() {
        let (_dir, config) = fake(
            r#"
expect '"method":"thread/start"'
echo '{"id":2,"result":{"thread":{"id":"thread"}}}'
expect '"method":"turn/start"'
echo '{"id":3,"result":{"turn":{"id":"turn"}}}'
echo '{"method":"item/completed","params":{"threadId":"thread","turnId":"turn","item":{"id":"a","type":"collabAgentToolCall","tool":"spawnAgent","senderThreadId":"thread","status":"completed","receiverThreadIds":["child"]}}}'
echo '{"method":"turn/started","params":{"threadId":"child","turn":{"id":"active"}}}'
echo '{"id":21,"method":"item/permissions/requestApproval","params":{"threadId":"unknown","turnId":"active"}}'
expect '"permissions":{}'
echo '{"id":22,"method":"item/permissions/requestApproval","params":{"threadId":"child","turnId":"stale"}}'
expect '"permissions":{}'
echo '{"method":"turn/completed","params":{"threadId":"child","turn":{"id":"stale"}}}'
echo '{"id":23,"method":"item/permissions/requestApproval","params":{"threadId":"child","turnId":"active","permissions":{"fileSystem":{"write":["/tree"]}}}}'
expect '"write":["/tree"]'
echo '{"id":25,"method":"item/commandExecution/requestApproval","params":{"threadId":"child","turnId":"active","command":"git status","availableDecisions":["accept","decline"]}}'
expect '"decision":"accept"'
echo '{"id":26,"method":"item/fileChange/requestApproval","params":{"threadId":"child","turnId":"active","grantRoot":"/other"}}'
expect '"decision":"decline"'
echo '{"method":"turn/completed","params":{"threadId":"child","turn":{"id":"active"}}}'
echo '{"id":27,"method":"item/commandExecution/requestApproval","params":{"threadId":"child","turnId":"active","availableDecisions":["accept","decline"]}}'
expect '"decision":"decline"'
echo '{"id":28,"method":"item/fileChange/requestApproval","params":{"threadId":"child","turnId":"active"}}'
expect '"error"'
echo '{"id":24,"method":"item/permissions/requestApproval","params":{"threadId":"child","turnId":"active"}}'
expect '"permissions":{}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"turn","status":"completed"}}}'
"#,
        );
        let (tx, rx) = mpsc::channel(8);
        let (events, mut out) = mpsc::channel(8);
        let task = tokio::spawn(run(config, turn(), rx, events));
        let mut routed = vec![];
        while let Some(event) = out.recv().await {
            if event["type"] == "request" {
                let id = event["data"]["id"].clone();
                routed.push(id.clone());
                let (reply, result) = oneshot::channel();
                let response = match event["data"]["method"].as_str().unwrap() {
                    "item/permissions/requestApproval" => {
                        json!({"permissions":{"fileSystem":{"write":["/tree"]}},"scope":"turn"})
                    }
                    "item/commandExecution/requestApproval" => json!({"decision":"accept"}),
                    "item/fileChange/requestApproval" => json!({"decision":"decline"}),
                    _ => panic!("Unexpected child request"),
                };
                tx.send(Command::Respond {
                    id,
                    result: response,
                    reply,
                })
                .await
                .unwrap();
                result.await.unwrap().unwrap();
            }
        }
        task.await.unwrap().unwrap();
        assert_eq!(routed, vec![json!(23), json!(25), json!(26)]);
    }

    #[tokio::test]
    async fn full_duplex_steer_and_question_with_interleaved_notifications() {
        let (_dir, config) = fake(
            r#"
expect '"method":"thread/start"'
case "$line" in *'"dynamicTools"'*) ;; *) exit 32 ;; esac
echo '{"id":2,"result":{"thread":{"id":"thread"}}}'
expect '"method":"turn/start"'
echo '{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"turn","itemId":"1","delta":"Hi"}}'
echo '{"id":3,"result":{"turn":{"id":"turn"}}}'
echo '{"id":7,"method":"item/tool/requestUserInput","params":{"threadId":"thread","turnId":"turn","questions":[{"id":"q","question":"Which?"}]}}'
expect '"method":"turn/steer"'
case "$line" in *'"expectedTurnId":"turn"'*) ;; *) exit 33 ;; esac
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"wrong","status":"failed"}}}'
echo '{"id":4,"result":{"turnId":"turn"}}'
expect '"answers"'
echo '{"id":8,"method":"item/tool/call","params":{"threadId":"thread","turnId":"turn","tool":"old-tool"}}'
expect '"error"'
echo '{"id":9,"method":"item/tool/requestUserInput","params":{"threadId":"thread","turnId":"turn","questions":[{"isSecret":true}]}}'
expect '"error"'
echo '{"method":"item/completed","params":{"threadId":"thread","turnId":"turn","item":{"type":"agentMessage","id":"1","text":"Hi!"}}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"turn","status":"completed"}}}'
"#,
        );
        let (tx, rx) = mpsc::channel(8);
        let (events, mut out) = mpsc::channel(8);
        let task = tokio::spawn(run(config, turn(), rx, events));
        let mut kinds = vec![];
        while let Some(event) = out.recv().await {
            kinds.push(event["type"].as_str().unwrap().to_owned());
            if event["type"] == "request" {
                assert_eq!(event["data"]["id"], 7);
                let (reply, result) = oneshot::channel();
                tx.send(Command::Steer {
                    text: "more".into(),
                    reply,
                })
                .await
                .unwrap();
                result.await.unwrap().unwrap();
                let (reply, result) = oneshot::channel();
                tx.send(Command::Respond {
                    id: json!(7),
                    result: json!({"answers":{"q":{"answers":["A"]}}}),
                    reply,
                })
                .await
                .unwrap();
                result.await.unwrap().unwrap();
            }
        }
        task.await.unwrap().unwrap();
        assert_eq!(
            kinds,
            [
                "session.bound",
                "turn.started",
                "message.started",
                "message.delta",
                "request",
                "message.completed",
                "turn.completed"
            ]
        );
    }

    #[tokio::test]
    async fn wrong_ack_is_ambiguous_and_cancel_interrupts_the_current_turn() {
        let (_dir, config) = fake(
            r#"
expect '"method":"thread/resume"'
echo '{"id":2,"result":{"thread":{"id":"thread"}}}'
expect '"method":"turn/start"'
echo '{"id":3,"result":{"turn":{"id":"turn"}}}'
expect '"method":"turn/steer"'
echo '{"id":4,"result":{"turnId":"wrong"}}'
expect '"method":"turn/interrupt"'
echo '{"id":5,"result":{}}'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"turn","status":"interrupted"}}}'
"#,
        );
        let (tx, rx) = mpsc::channel(8);
        let (events, mut out) = mpsc::channel(8);
        let task = tokio::spawn(run(
            config,
            Turn {
                thread: Some("thread".into()),
                ..turn()
            },
            rx,
            events,
        ));
        assert_eq!(out.recv().await.unwrap()["type"], "session.bound");
        assert_eq!(out.recv().await.unwrap()["type"], "turn.started");
        let (reply, result) = oneshot::channel();
        tx.send(Command::Steer {
            text: "question".into(),
            reply,
        })
        .await
        .unwrap();
        assert_eq!(result.await.unwrap().unwrap_err().1, "steer_unknown");
        tx.send(Command::Cancel).await.unwrap();
        assert_eq!(out.recv().await.unwrap()["data"]["status"], "cancelled");
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn revoked_approval_cannot_be_accepted() {
        let (_dir, config) = fake(
            r#"
expect '"method":"thread/start"'
echo '{"id":2,"result":{"thread":{"id":"thread"}}}'
expect '"method":"turn/start"'
echo '{"id":3,"result":{"turn":{"id":"turn"}}}'
echo '{"id":"req","method":"item/fileChange/requestApproval","params":{"threadId":"thread","turnId":"turn","itemId":"x"}}'
echo '{"method":"serverRequest/resolved","params":{"threadId":"thread","requestId":"req"}}'
expect '"method":"turn/interrupt"'
echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"turn","status":"interrupted"}}}'
"#,
        );
        let (tx, rx) = mpsc::channel(8);
        let (events, mut out) = mpsc::channel(8);
        let task = tokio::spawn(run(config, turn(), rx, events));
        for kind in [
            "session.bound",
            "turn.started",
            "request",
            "request.resolved",
        ] {
            let event = out.recv().await.unwrap();
            assert_eq!(event["type"], kind);
            if kind.starts_with("request") {
                assert_eq!(event["data"]["id"], "req");
            }
        }
        let (reply, result) = oneshot::channel();
        tx.send(Command::Respond {
            id: json!("req"),
            result: json!({"decision":"accept"}),
            reply,
        })
        .await
        .unwrap();
        assert_eq!(result.await.unwrap().unwrap_err().0, StatusCode::CONFLICT);
        tx.send(Command::Cancel).await.unwrap();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn mismatched_resume_is_never_restarted() {
        let (_dir, config) = fake(
            r#"
expect '"method":"thread/resume"'
echo '{"id":2,"result":{"thread":{"id":"wrong"}}}'
"#,
        );
        let (_tx, rx) = mpsc::channel(8);
        let (events, mut out) = mpsc::channel(8);
        let err = run(
            config,
            Turn {
                thread: Some("right".into()),
                ..turn()
            },
            rx,
            events,
        )
        .await
        .unwrap_err();
        assert_eq!(err.1, "codex_protocol");
        assert!(out.recv().await.is_none());
    }
}
#[test]
fn only_explicit_full_access_removes_the_native_sandbox() {
    let roots = vec![PathBuf::from("checked-tree")];
    for (mode, reviewer) in [
        (ApprovalMode::User, "user"),
        (ApprovalMode::AutoReview, "auto_review"),
    ] {
        let access = Access::new(mode, &roots);
        assert_eq!(access.sandbox, "workspace-write");
        assert_eq!(access.reviewer, reviewer);
        assert_eq!(access.policy, "on-request");
        assert_eq!(access.turn_policy["writableRoots"], json!(roots));
        assert_eq!(access.turn_policy["networkAccess"], false);
    }
    let full = Access::new(ApprovalMode::FullAccess, &roots);
    assert_eq!(full.sandbox, "danger-full-access");
    assert_eq!(full.turn_policy["type"], "dangerFullAccess");
    assert_eq!(full.policy, "never");
}
