//! Full duplex: server requests must not block processing an interrupt,
// turn completion, another server request, or a steer acknowledgement.
use super::*;
use std::collections::HashMap;
use tokio::time::{Duration, Instant};

#[derive(Clone, Copy)]
enum Request {
    Approval { cancel_on_deny: bool },
    Permissions,
    Question,
    Tool,
}

impl Request {
    fn parse(method: &str, params: &Value, tools: &[Value]) -> Option<Self> {
        match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                let choices = &params["availableDecisions"];
                if choices.is_null() {
                    return Some(Self::Approval {
                        cancel_on_deny: false,
                    });
                }
                let options = choices.as_array()?;
                let has = |action: &str| options.iter().any(|o| o == action);
                // Never substitute a persistent grant for a one-time approval.
                (has("accept") && (has("decline") || has("cancel"))).then_some(Self::Approval {
                    cancel_on_deny: !has("decline"),
                })
            }
            "item/permissions/requestApproval" => Some(Self::Permissions),
            "item/tool/requestUserInput" => {
                let questions = params["questions"].as_array()?;
                if !(1..=4).contains(&questions.len())
                    || params.to_string().len() > 65_536
                    || questions.iter().any(|q| q["isSecret"] == true)
                {
                    return None;
                }
                Some(Self::Question)
            }
            // In a resumed thread Codex may remember an old registry. Only
            // forward calls matching the current run's selected definitions.
            "item/tool/call"
                if params["tool"].is_string()
                    && tools.iter().any(|t| {
                        t["name"] == params["tool"] && t["namespace"] == params["namespace"]
                    }) =>
            {
                Some(Self::Tool)
            }
            _ => None,
        }
    }

    fn accepts(self, result: &Value) -> bool {
        match self {
            Self::Approval { .. } => matches!(
                result["decision"].as_str(),
                Some("accept" | "decline" | "cancel")
            ),
            Self::Permissions => result["permissions"].is_object() && result["scope"] == "turn",
            Self::Question => result["answers"].is_object(),
            Self::Tool => result["success"].is_boolean() && result["contentItems"].is_array(),
        }
    }
}

fn uncertain() -> Problem {
    Problem(
        StatusCode::BAD_GATEWAY,
        "steer_unknown",
        "Codex не подтвердил доставку сообщения в текущем ходе.",
    )
}

fn steer_result(message: &Value, turn: &str) -> Result<()> {
    if !message["error"].is_null() {
        Err(inactive())
    } else if message["result"]["turnId"] == turn {
        Ok(())
    } else {
        Err(uncertain())
    }
}

struct Pending {
    expires: Instant,
    reply: oneshot::Sender<Result<()>>,
}

impl Pending {
    fn new(reply: oneshot::Sender<Result<()>>) -> Self {
        Self {
            expires: Instant::now() + Duration::from_secs(15),
            reply,
        }
    }
}

pub(super) async fn drive(
    rpc: &mut Rpc,
    thread: &str,
    turn: &str,
    selection: &Turn,
    home: &std::path::Path,
    commands: &mut mpsc::Receiver<Command>,
    events: &mpsc::Sender<Value>,
) -> Result<&'static str> {
    let tools = &selection.tools;
    let mut project = project::Projection::default();
    let mut usage = project::Counters::new(selection.thread.is_some(), &selection.model);
    let mut steers = HashMap::<u64, Pending>::new();
    let mut requests = HashMap::<String, (Request, Value)>::new();
    let mut child_turns = HashMap::<String, String>::new();
    let mut interrupt = None;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let status = loop {
        project.agents.dispatch(rpc).await?;
        let message = if let Some(queued) = rpc.queued.pop_front() {
            queued
        } else {
            tokio::select! {
                frame = rpc.read() => frame?,
                _ = events.closed() => return Err(inactive()),
                _ = tick.tick() => {
                    let now = Instant::now();
                    if interrupt.is_some_and(|deadline| deadline <= now) {
                        return Err(protocol());
                    }
                    for (_, expired) in steers.extract_if(|_, pending| pending.expires <= now) {
                        let _ = expired.reply.send(Err(uncertain()));
                    }
                    continue;
                }
                command = commands.recv(), if interrupt.is_none() => {
                    match command {
                        None | Some(Command::Cancel) => {
                            rpc.send("turn/interrupt", json!({"threadId":thread,"turnId":turn})).await?;
                            interrupt = Some(Instant::now() + Duration::from_secs(10));
                        }
                        Some(Command::Steer { text, reply }) => {
                            if !reply.is_closed() {
                                let id = rpc.send("turn/steer", json!({
                                    "threadId":thread,"expectedTurnId":turn,
                                    "input":[{"type":"text","text":text}]
                                })).await?;
                                steers.insert(id, Pending::new(reply));
                            }
                        }
                        Some(Command::Respond { id, mut result, reply }) => {
                            let key = id.to_string();
                            if let Some((request,_))=requests.get(&key) && request.accepts(&result) {
                                if matches!(request,Request::Approval{cancel_on_deny:true}) && result["decision"]=="decline" {
                                    result["decision"]=json!("cancel");
                                }
                                requests.remove(&key);
                                rpc.write(json!({"id":id,"result":result})).await?;
                                let _ = reply.send(Ok(()));
                            } else {
                                let _ = reply.send(Err(inactive()));
                            }
                        }
                    }
                    continue;
                }
            }
        };
        let Some(method) = message["method"].as_str() else {
            if let Some(pending) = message["id"].as_u64().and_then(|id| steers.remove(&id)) {
                let _ = pending.reply.send(steer_result(&message, turn));
            } else if let Some(event) = project.agents.reply(thread, &message) {
                publish(events, event).await?;
            }
            continue;
        };
        let params = &message["params"];
        let current = params["threadId"] == thread && params["turnId"] == turn;
        let child = params["threadId"]
            .as_str()
            .filter(|id| *id != thread && project.agents.running(id));
        if let Some(id) = child {
            if method == "turn/started"
                && let Some(child_turn) = params["turn"]["id"].as_str()
            {
                child_turns.insert(id.to_owned(), child_turn.to_owned());
            }
            if method == "turn/completed"
                && child_turns
                    .get(id)
                    .is_some_and(|active| params["turn"]["id"] == *active)
            {
                child_turns.remove(id);
            }
        }
        // A tracked child uses the same tool and approval paths as the root.
        // User questions remain the root agent's responsibility.
        let child_tool = matches!(
            method,
            "item/tool/call"
                | "item/permissions/requestApproval"
                | "item/commandExecution/requestApproval"
                | "item/fileChange/requestApproval"
        ) && child
            .and_then(|id| child_turns.get(id))
            .is_some_and(|id| params["turnId"] == *id);
        if let Some(id) = message.get("id").filter(|v| !v.is_null()) {
            let key = id.to_string();
            if requests.contains_key(&key) {
                return Err(protocol());
            }
            if interrupt.is_none()
                && (current || child_tool)
                && let Some(request) = Request::parse(method, params, tools)
            {
                requests.insert(key, (request, params["threadId"].clone()));
                publish(
                    events,
                    json!({"type":"request","data":{"id":id,"method":method,"params":params}}),
                )
                .await?;
            } else if method == "item/commandExecution/requestApproval"
                && let Some(options) = params["availableDecisions"].as_array()
                && let Some(deny) = options
                    .iter()
                    .find(|action| *action == "decline" || *action == "cancel")
            {
                rpc.write(json!({"id":id,"result":{"decision":deny}}))
                    .await?;
            } else if method == "item/permissions/requestApproval" {
                rpc.write(json!({"id":id,"result":{"permissions":{},"scope":"turn"}}))
                    .await?;
            } else {
                rpc.reject(id).await?;
            }
            continue;
        }
        // A notification after our own response is only an acknowledgement.
        // An outstanding request was withdrawn by Codex and must disappear
        // from the user's pending list without inventing an answer.
        if method == "serverRequest/resolved"
            && let Some((_, owner)) = requests.get(&params["requestId"].to_string())
            && *owner == params["threadId"]
        {
            requests.remove(&params["requestId"].to_string());
            publish(
                events,
                json!({"type":"request.resolved","data":{"id":params["requestId"]}}),
            )
            .await?;
        }
        if params["threadId"] != thread {
            continue;
        }
        if method == "turn/completed" && params["turn"]["id"] == turn {
            break match params["turn"]["status"].as_str() {
                Some("completed") => "succeeded",
                Some("interrupted") => "cancelled",
                Some("failed") => "failed",
                _ => return Err(protocol()),
            };
        }
        if method == "thread/tokenUsage/updated" {
            if current {
                if let Some(event) = usage.update(&params["tokenUsage"]) {
                    publish(events, event).await?;
                }
            } else {
                usage.resume(&params["tokenUsage"]["total"]);
            }
        }
        if current
            && method == "model/rerouted"
            && let Some(model) = params["toModel"].as_str()
        {
            usage.reroute(model);
        }
        if current {
            for mut event in project.observe(method, params, home) {
                // Hosty dynamic tool aliases carry a digest, not a readable server name.
                if event["type"] == "tool.started"
                    && let Some(alias) = event["data"]["name"]
                        .as_str()
                        .filter(|s| s.starts_with("mcp_"))
                    && let Some(definition) = tools.iter().find(|t| t["name"] == alias)
                    && let Some((source, _)) = definition["description"]
                        .as_str()
                        .and_then(|s| s.split_once(" · "))
                {
                    event["data"]["toolSource"] = json!(source);
                }
                publish(events, event).await?;
            }
        }
    };
    for pending in steers.into_values() {
        let _ = pending.reply.send(Err(uncertain()));
    }
    // Let metadata already requested for completed children arrive. Never
    // delay or fail the root result on an unavailable child history.
    if status == "succeeded" {
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            while project.agents.pending() {
                let message = rpc.read().await?;
                if message["method"].is_null() {
                    if let Some(event) = project.agents.reply(thread, &message) {
                        publish(events, event).await?;
                    }
                    project.agents.dispatch(rpc).await?;
                }
            }
            Ok::<(), Problem>(())
        })
        .await;
    }
    for event in project.finish(status) {
        publish(events, event).await?;
    }
    Ok(status)
}
#[test]
fn command_approval_requires_a_one_time_choice() {
    let parse = |choices: Value| {
        Request::parse(
            "item/commandExecution/requestApproval",
            &json!({"availableDecisions":choices}),
            &[],
        )
    };
    assert!(parse(json!(["acceptForSession", "decline"])).is_none());
    assert!(matches!(
        parse(json!(["accept", "cancel"])),
        Some(Request::Approval {
            cancel_on_deny: true
        })
    ));
    assert!(matches!(
        parse(json!(["accept", "decline"])),
        Some(Request::Approval {
            cancel_on_deny: false
        })
    ));
}
