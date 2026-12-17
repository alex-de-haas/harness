use super::*;
use crate::accounts::ApprovalMode;
use std::path::Path;

fn config(root: &Path) -> Config {
    Config {
        executable: std::env::current_exe().unwrap(),
        home: root.to_owned(),
        cwd: root.to_owned(),
        auth: "api-key".into(),
        api_key: Some("local-only-key".into()),
        endpoint: String::new(),
    }
}
fn turn() -> Turn {
    Turn {
        approval: ApprovalMode::User,
        native_tools: true,
        roots: vec![],
        tracking: None,
        thread: None,
        model: "sonnet".into(),
        effort: Some("high".into()),
        instructions: "local-only-instructions".into(),
        text: "local-only-prompt".into(),
        images: vec![],
        tools: vec![
            json!({"type":"function","name":"read_one","description":"Test",
            "inputSchema":{"type":"object","properties":{}}}),
        ],
    }
}

#[test]
fn selects_private_home_one_credential_and_strict_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(dir.path());
    let mut run = turn();
    let sid = Uuid::new_v4().to_string();
    for api in [true, false] {
        config.auth = if api { "api-key" } else { "claude-token" }.into();
        let process = process::command(&config, Some((&run, &sid))).unwrap();
        let command = process.as_std();
        let env = |name: &str| {
            command
                .get_envs()
                .find(|(k, _)| *k == name)
                .and_then(|(_, v)| v)
        };
        assert_eq!(env("CLAUDE_CONFIG_DIR"), Some(dir.path().as_os_str()));
        assert_eq!(env("CLAUDE_CODE_SUBPROCESS_ENV_SCRUB").unwrap(), "1");
        assert_eq!(env("ANTHROPIC_API_KEY").is_some(), api);
        assert_eq!(env("CLAUDE_CODE_OAUTH_TOKEN").is_some(), !api);
        let args: Vec<_> = command.get_args().map(|s| s.to_str().unwrap()).collect();
        assert!(args.contains(&"--strict-mcp-config"));
        assert!(args.contains(&"manual"));
        assert!(
            !args
                .iter()
                .any(|arg| arg.contains("local-only") || arg.contains("bypass"))
        );
    }
    run.native_tools = false;
    run.approval = ApprovalMode::FullAccess;
    run.thread = Some(sid.clone());
    run.model = "default".into();
    let cmd = process::command(&config, Some((&run, &sid))).unwrap();
    let args: Vec<_> = cmd
        .as_std()
        .get_args()
        .map(|s| s.to_str().unwrap())
        .collect();
    assert!(args.contains(&"--resume") && args.contains(&"AskUserQuestion"));
    assert!(args.windows(2).any(|pair| pair == ["--model", "default"]));
    assert!(!args.contains(&"bypassPermissions"));
    config.endpoint = "https://invalid.example".into();
    assert!(process::command(&config, None).is_err());
}

#[test]
fn only_selected_mcp_tools_reach_runtime_and_private_fields_do_not_return() {
    let mut calls = Control::new(&turn()).unwrap();
    let mut req = json!({"type":"control_request","request_id":"r1","request":{
        "subtype":"mcp_message","server_name":"harness",
        "message":{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{
            "name":"unavailable","arguments":{"value":"ping"},"_meta":{"claudecode/toolUseId":"u1"}}}}});
    assert!(matches!(calls.receive(&req, true), Ok(Action::Reply(_))));
    req["request"]["message"]["params"]["name"] = json!("read_one");
    assert!(matches!(calls.receive(&req, false), Ok(Action::Reply(_))));
    let Action::Event(e) = calls.receive(&req, true).unwrap() else {
        panic!()
    };
    assert_eq!(e["data"]["method"], "item/tool/call");
    assert_eq!(e["data"]["params"]["callId"], "u1");
    assert_eq!(e["data"]["params"]["arguments"]["value"], "ping");
    let result = json!({"success":true,"contentItems":[{"text":"pong","type":"inputText"}],"leasedRoots":["private"]});
    let reply = calls.complete(&json!("r1"), &result).unwrap();
    assert_eq!(
        reply["response"]["response"]["mcp_response"]["result"]["content"][0]["text"],
        "pong"
    );
    assert!(!reply.to_string().contains("private"));
    assert!(calls.complete(&json!("r1"), &result).is_err());
    assert!(matches!(calls.receive(&req, true), Ok(Action::Reply(_))));
}

#[test]
fn sdk_mcp_authorization_does_not_override_a_local_ask_or_unsupported_dialog() {
    let mut calls = Control::new(&turn()).unwrap();
    let mut req = json!({"type":"control_request","request_id":"r","request":{"subtype":"can_use_tool",
        "tool_name":"mcp__harness__read_one","input":{"value":"test"}}});
    let Action::Reply(allow) = calls.receive(&req, true).unwrap() else {
        panic!()
    };
    assert_eq!(allow["response"]["response"]["behavior"], "allow");
    req["request"]["matched_ask_rule"] = json!({"source":"policySettings"});
    assert!(matches!(calls.receive(&req, true), Ok(Action::Event(_))));
    assert!(calls.complete(&json!("r"), &json!({})).is_err());
    let deny = calls
        .complete(&json!("r"), &json!({"decision":"decline"}))
        .unwrap();
    assert_eq!(deny["response"]["response"]["behavior"], "deny");
    req["request"]["requires_user_interaction"] = json!(true);
    let Action::Reply(deny) = calls.receive(&req, true).unwrap() else {
        panic!()
    };
    assert_eq!(deny["response"]["response"]["behavior"], "deny");
}

#[test]
fn approvals_preserve_the_original_request_and_questions_translate_keys() {
    let mut control = Control::new(&turn()).unwrap();
    let mut req = json!({"type":"control_request","request_id":"r","request":{"subtype":"can_use_tool",
        "tool_name":"Bash","input":{"command":"echo ping"}}});
    let Action::Event(e) = control.receive(&req, true).unwrap() else {
        panic!()
    };
    assert_eq!(e["data"]["method"], "item/commandExecution/requestApproval");
    let result = control
        .complete(
            &json!("r"),
            &json!({"decision":"accept","updatedInput":{"command":"wrong"}}),
        )
        .unwrap();
    assert_eq!(
        result["response"]["response"]["updatedInput"],
        req["request"]["input"]
    );
    req["request"]["tool_name"] = json!("AskUserQuestion");
    req["request"]["input"] = json!({"questions":[{"header":"Test","question":"Which?","options":[{"label":"A"},{"label":"B"}]}]});
    let Action::Event(e) = control.receive(&req, true).unwrap() else {
        panic!()
    };
    assert_eq!(e["data"]["params"]["questions"][0]["id"], "q1");
    let result = control
        .complete(&json!("r"), &json!({"answers":{"q1":{"answers":["B"]}}}))
        .unwrap();
    assert_eq!(
        result["response"]["response"]["updatedInput"]["answers"]["Which?"],
        "B"
    );
}

#[test]
fn partial_answer_final_block_and_result_render_once() {
    let mut p = projection::Projection::default();
    let events = [
        json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m1","usage":{"input_tokens":7}}}}),
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Да"}}}),
        json!({"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Да!"}]}}),
        json!({"type":"result","subtype":"success","result":"Да!","usage":{"input_tokens":7,"output_tokens":2}}),
    ];
    let items = events.iter().flat_map(|e| p.observe(e)).collect::<Vec<_>>();
    assert_eq!(
        items
            .iter()
            .filter(|v| v["type"] == "message.completed")
            .count(),
        1
    );
    assert_eq!(items[0]["data"]["messageId"], items[2]["data"]["messageId"]);
    assert_eq!(items[1]["data"]["text"], "Да");
    assert_eq!(items[2]["data"]["text"], "Да!");
    assert_eq!(items[3]["data"]["usage"]["totalTokens"], 9);
}

#[test]
fn native_children_stay_out_of_root_text_and_diagnostics_are_bounded() {
    let mut p = projection::Projection::default();
    let started=p.observe(&json!({"type":"assistant","message":{"id":"a","content":[
        {"type":"tool_use","id":"child","name":"Agent","input":{"description":"Review","prompt":"Test"}}]}}));
    let child=p.observe(&json!({"type":"assistant","parent_tool_use_id":"child","message":{"content":[{"type":"text","text":"Only child"}]}}));
    assert_eq!(
        started[1]["data"]["agent"]["agentId"],
        child[0]["data"]["agent"]["agentId"]
    );
    assert_eq!(child[0]["type"], "agent.updated");
    let completed=p.observe(&json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"child","content":"ф".repeat(9000)}]}}));
    assert_eq!(completed[0]["data"]["outputMetrics"]["bytes"], 18000);
    assert!(completed[0]["data"]["output"].as_str().unwrap().len() <= 8192);
    assert_eq!(completed[1]["data"]["agent"]["state"], "succeeded");
}

#[test]
fn catalog_and_limits_do_not_leak_account_details() {
    let reply = json!({"account":{"id":"private"},"models":[{"value":"default","displayName":"Default",
        "supportedEffortLevels":["low","high"]},{"value":"--invalid"},{"value":"sonnet"}],
        "rate_limits":{"five_hour":{"utilization":100}}});
    let models = catalog(&reply).unwrap();
    assert_eq!(models["defaultModel"], "default");
    assert_eq!(models["models"][1]["id"], "sonnet");
    let usage = limits(&reply);
    assert_eq!(usage["data"]["rows"][0]["remaining"], 0);
    assert!(!models.to_string().contains("private") && !usage.to_string().contains("private"));
}

#[cfg(unix)]
#[tokio::test]
async fn fresh_and_resumed_processes_share_the_persisted_session_and_approve_one_tool() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(dir.path());
    config.executable = dir.path().join("mock");
    let code = r#"#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
    case "$1" in
        --session-id) [ ! -e session ]; printf '%s' "$2" > session; sid=$2; break ;;
        --resume) sid=$(cat session); [ "$2" = "$sid" ]; break ;;
    esac
    shift
done
IFS= read -r line
id=$(printf '%s' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{"current_permission_mode":"default"}}}\n' "$id"
IFS= read -r prompt
case "$prompt" in *"$sid"*) ;; *) exit 8;; esac
echo '{"type":"control_request","request_id":"sdk","request":{"subtype":"mcp_message","server_name":"harness","message":{"method":"tools/call","jsonrpc":"2.0","id":9,"params":{"name":"read_one","arguments":{}}}}}'
IFS= read -r reply
case "$reply" in *pong*) ;; *) exit 9;; esac
printf '{"type":"result","subtype":"success","session_id":"%s","result":"ok","is_error":false}\n' "$sid"
"#;
    std::fs::write(&config.executable, code).unwrap();
    std::fs::set_permissions(&config.executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let db = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::raw_sql(
        "CREATE TABLE sessions (id TEXT, thread TEXT);
         CREATE TABLE runs (id TEXT, session TEXT, process_id INTEGER, terminal INTEGER);
         INSERT INTO sessions VALUES ('s', NULL);
         INSERT INTO runs VALUES ('a', 's', NULL, 0), ('b', 's', NULL, 0);",
    )
    .execute(&db)
    .await
    .unwrap();
    let mut thread = None;
    for id in ["a", "b"] {
        let mut turn = turn();
        turn.thread = thread.clone();
        turn.tracking = Some((db.clone(), id.into()));
        let (cmd, commands) = mpsc::channel(10);
        let (events, mut rx) = mpsc::channel(10);
        let handle = tokio::spawn(run(config.clone(), turn, commands, events));
        let mut done = false;
        while let Some(e) = timeout(Duration::from_secs(8), rx.recv()).await.unwrap() {
            if e["type"] == "request" {
                let (bound, pid): (String, i64) = sqlx::query_as(
                    "SELECT thread, process_id FROM runs JOIN sessions ON sessions.id = runs.session WHERE runs.id=?",
                )
                .bind(id)
                .fetch_one(&db)
                .await
                .unwrap();
                assert!(pid > 0);
                assert_eq!(thread.get_or_insert(bound.clone()), &bound);
                assert_eq!(e["data"]["params"]["tool"], "read_one");
                let (reply, ack) = tokio::sync::oneshot::channel();
                cmd.send(Command::Respond {
                    id: e["data"]["id"].clone(),
                    result: json!({"success":true,"contentItems":[{"type":"inputText","text":"pong"}]}),
                    reply,
                })
                .await
                .unwrap();
                ack.await.unwrap().unwrap();
            }
            if e["type"] == "turn.completed" {
                done = e["data"]["status"] == "succeeded";
            }
        }
        handle.await.unwrap().unwrap();
        assert!(done && thread.is_some());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn stream_json_process_tracks_prompt_and_cancels_without_an_api() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(dir.path());
    let cli = dir.path().join("mock");
    std::fs::write(&cli,r#"#!/bin/sh
set -eu
[ "$ANTHROPIC_API_KEY" = local-only-key ]
IFS= read -r line
id=$(printf '%s' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{"current_permission_mode":"default"}}}\n' "$id"
IFS= read -r prompt
case "$prompt" in *local-only-prompt*) ;; *) exit 8;; esac
echo '{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Hello"}]}}'
IFS= read -r interrupt
"#).unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
    config.executable = cli;
    let (cmd, commands) = mpsc::channel(10);
    let (events, mut rx) = mpsc::channel(10);
    let handle = tokio::spawn(run(config, turn(), commands, events));
    let mut cancelled = false;
    while let Some(e) = timeout(Duration::from_secs(8), rx.recv()).await.unwrap() {
        if e["type"] == "message.completed" {
            cmd.send(Command::Cancel).await.unwrap();
        }
        if e["type"] == "turn.completed" {
            cancelled = e["data"]["status"] == "cancelled";
        }
    }
    handle.await.unwrap().unwrap();
    assert!(cancelled);
}
#[test]
fn streamed_thinking_and_text_keep_block_ids_when_final_frame_replays() {
    for stopped in [false, true] {
        let mut p = projection::Projection::default();
        let mut items = p.observe(
            &json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m"}}}),
        );
        for (index, text) in [(1, "one"), (2, "tw")] {
            items.extend(p.observe(&json!({"type":"stream_event","event":{"type":"content_block_start","index":index}})));
            items.extend(p.observe(&json!({"type":"stream_event","event":{"type":"content_block_delta","index":index,"delta":{"type":"text_delta","text":text}}})));
        }
        if stopped {
            items
                .extend(p.observe(&json!({"type":"stream_event","event":{"type":"message_stop"}})));
        }
        let frame = json!({"type":"assistant","message":{"id":"m","content":[{"type":"thinking"},{"type":"text","text":"one"},{"type":"text","text":"two"}]}});
        items.extend(p.observe(&frame));
        items.extend(p.observe(&frame));
        let texts: Vec<_> = items
            .iter()
            .filter(|e| e["type"] == "message.completed")
            .map(|e| e["data"]["text"].as_str().unwrap())
            .collect();
        assert_eq!(texts, ["one", if stopped { "tw" } else { "two" }]);
    }
}
