//! Claude's SDK MCP transport is nested in stream-json. There is no port,
//! external server, or service credential in the agent process.
use super::*;
use std::collections::{HashMap, HashSet};

enum Pending {
    Tool(Value),
    Approval(Value),
    Question(Value),
}
pub(super) enum Action {
    Reply(Value),
    Event(Value),
    Ignore,
}

#[derive(Default)]
pub(super) struct Control {
    tools: Vec<Value>,
    pending: HashMap<String, Pending>,
    calls: HashSet<String>,
    native: bool,
}

fn deny() -> Value {
    json!({"behavior":"deny","message":"Permission was not granted."})
}
fn answer(id: &str, result: Value) -> Value {
    json!({"type":"control_response","response":{"request_id":id,"subtype":"success","response":result}})
}
fn mcp(id: &Value, result: Value) -> Value {
    json!({"mcp_response":{"jsonrpc":"2.0","id":id,"result":result}})
}
fn error(id: &Value) -> Value {
    json!({"mcp_response":{"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Not available for this run"}}})
}
fn ask(input: &Value) -> Option<Value> {
    let list = input["questions"].as_array()?;
    if !(1..=4).contains(&list.len()) || input.to_string().len() > 65_536 {
        return None;
    }
    let mut keys = HashSet::new();
    let mut result = Vec::new();
    for (index, q) in list.iter().enumerate() {
        let title = q["question"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 4000)?;
        if !keys.insert(title) || q["isSecret"] == true {
            return None;
        }
        let options = q["options"].as_array()?;
        if options.len() > 8
            || options.iter().any(|o| {
                o["label"]
                    .as_str()
                    .is_none_or(|s| s.trim().is_empty() || s.len() > 500)
            })
        {
            return None;
        }
        result.push(
            json!({"id":format!("q{}",index+1),"header":q["header"],"question":title,
            "isOther":true,"options":options}),
        );
    }
    Some(json!({"questions":result}))
}

fn respond(p: &Pending, result: &Value) -> Result<Value> {
    Ok(match p {
        Pending::Tool(id) => {
            let success = result["success"].as_bool().ok_or_else(inactive)?;
            let items = result["contentItems"].as_array().ok_or_else(inactive)?;
            let content: Vec<_> = items
                .iter()
                .filter_map(|item| Some(json!({"type":"text","text":item["text"].as_str()?})))
                .collect();
            // The authorized runtime may add bookkeeping such as leasedRoots.
            // None of those fields belong to the tool's MCP response.
            mcp(id, json!({"content":content,"isError":!success}))
        }
        Pending::Approval(original) => match result["decision"].as_str() {
            Some("accept") => json!({"behavior":"allow","updatedInput":original}),
            Some("decline" | "cancel") => deny(),
            _ => return Err(inactive()),
        },
        Pending::Question(original) => {
            let mut input = original.clone();
            let mut answers = json!({});
            for (index, q) in array(&input["questions"]).iter().enumerate() {
                let key = format!("q{}", index + 1);
                let items = result["answers"][&key]["answers"]
                    .as_array()
                    .ok_or_else(inactive)?;
                let choices: Vec<_> = items.iter().filter_map(Value::as_str).collect();
                if choices.is_empty() || choices.len() != items.len() {
                    return Err(inactive());
                }
                answers[text(&q["question"])?] = json!(choices.join(", "));
            }
            input["answers"] = answers;
            json!({"behavior":"allow","updatedInput":input})
        }
    })
}

impl Control {
    pub fn new(turn: &Turn) -> Result<Self> {
        let mut tools = Vec::new();
        let mut seen = HashSet::new();
        for t in &turn.tools {
            let name = text(&t["name"])?;
            if name.len() > 128
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                || !seen.insert(name)
                || !t["inputSchema"].is_object()
            {
                return Err(protocol());
            }
            tools.push(json!({"name":name,"inputSchema":t["inputSchema"],"description":t["description"].as_str().unwrap_or("")}));
        }
        Ok(Self {
            tools,
            native: turn.native_tools,
            ..Self::default()
        })
    }
    pub fn initialize(&self, instructions: &str) -> Value {
        let servers: Vec<_> = if self.tools.is_empty() {
            vec![]
        } else {
            vec!["harness"]
        };
        json!({"subtype":"initialize","sdkMcpServers":servers,
            "promptSuggestions":false,"forwardSubagentText":true,"appendSystemPrompt":instructions})
    }
    fn contains(&self, name: &str) -> bool {
        self.tools.iter().any(|tool| tool["name"] == name)
    }
    fn forward(
        &mut self,
        id: &str,
        pending: Pending,
        method: &str,
        params: Value,
    ) -> Result<Action> {
        if self.pending.len() >= 128 || self.pending.insert(id.into(), pending).is_some() {
            return Err(protocol());
        }
        Ok(Action::Event(event(
            "request",
            json!({"id":id,"method":method,"params":params}),
        )))
    }
    fn mcp(&mut self, id: &str, request: &Value, active: bool) -> Result<Action> {
        let packet = &request["message"];
        let rpc_id = &packet["id"];
        let reply = |result| Ok(Action::Reply(answer(id, result)));
        if request["server_name"] != "harness"
            || self.tools.is_empty()
            || packet["jsonrpc"] != "2.0"
        {
            return reply(error(rpc_id));
        }
        let params = &packet["params"];
        match packet["method"].as_str() {
            Some("initialize") => reply(mcp(
                rpc_id,
                json!({"protocolVersion":params["protocolVersion"],
                "capabilities":{"tools":{}},"serverInfo":{"name":"harness","version":"1"}}),
            )),
            Some("notifications/initialized") => reply(json!({})),
            Some("tools/list") => reply(mcp(rpc_id, json!({"tools":self.tools}))),
            Some("tools/call") if active => {
                let tool = text(&params["name"])?;
                let args = &params["arguments"];
                let call = params["_meta"]["claudecode/toolUseId"]
                    .as_str()
                    .unwrap_or(id);
                if !self.contains(tool)
                    || rpc_id.is_null()
                    || !args.is_object()
                    || args.to_string().len() > 1_048_576
                    || call.is_empty()
                    || call.len() > 512
                    || !self.calls.insert(call.to_owned())
                {
                    return reply(error(rpc_id));
                }
                self.forward(
                    id,
                    Pending::Tool(rpc_id.clone()),
                    "item/tool/call",
                    json!({"tool":tool,"arguments":args,"callId":call}),
                )
            }
            _ => reply(error(rpc_id)),
        }
    }
    fn permission(&mut self, id: &str, req: &Value) -> Result<Action> {
        let name = text(&req["tool_name"])?;
        let input = &req["input"];
        let reject = || Ok(Action::Reply(answer(id, deny())));
        if !input.is_object()
            || req["non_blocking"] == true
            || (name != "AskUserQuestion" && req["requires_user_interaction"] == true)
        {
            return reject();
        }
        if let Some(alias) = name.strip_prefix("mcp__harness__") {
            if !self.contains(alias)
                || req["mcp_server"].is_object()
                    && (req["mcp_server"]["source"] != "sdk"
                        || req["mcp_server"]["name"] != "harness")
            {
                return reject();
            }
            // A managed ask rule or a safety warning still requires a person,
            // even if the Core grant for this tool is "allow".
            if !req["matched_ask_rule"].is_null()
                || req["default_to_no"] == true
                || req["auto_mode_unchecked"] == true
                || matches!(
                    req["decision_reason_type"].as_str(),
                    Some("rule" | "classifier" | "safetyCheck")
                )
            {
                if input.to_string().len() > 64 * 1024 {
                    return reject();
                }
                return self.forward(
                    id,
                    Pending::Approval(input.clone()),
                    "item/commandExecution/requestApproval",
                    json!({"kind":name,"command":input.to_string(),"reason":req["description"]}),
                );
            }
            // This permits the request to reach our stdio adapter only. The
            // actual action still needs a matching live grant in Core.
            return Ok(Action::Reply(answer(
                id,
                json!({"behavior":"allow","updatedInput":input}),
            )));
        }
        if name == "AskUserQuestion" {
            let Some(params) = ask(input) else {
                return reject();
            };
            return self.forward(
                id,
                Pending::Question(input.clone()),
                "item/tool/requestUserInput",
                params,
            );
        }
        if !self.native
            || !matches!(
                name,
                "Bash"
                    | "Read"
                    | "Edit"
                    | "Write"
                    | "Glob"
                    | "Grep"
                    | "NotebookEdit"
                    | "Agent"
                    | "Task"
                    | "TaskOutput"
                    | "TaskStop"
                    | "WebFetch"
                    | "WebSearch"
            )
            || input.to_string().len() > 64 * 1024
        {
            return reject();
        }
        let method = if matches!(name, "Write" | "Edit" | "NotebookEdit") {
            "item/fileChange/requestApproval"
        } else {
            "item/commandExecution/requestApproval"
        };
        let params = json!({"kind":name,"command":input.to_string(),"reason":req["description"]});
        self.forward(id, Pending::Approval(input.clone()), method, params)
    }
    pub fn receive(&mut self, msg: &Value, active: bool) -> Result<Action> {
        let id = text(&msg["request_id"])?;
        if id.len() > 512 {
            return Err(protocol());
        }
        if msg["type"] == "control_cancel_request" {
            return Ok(if self.pending.remove(id).is_some() {
                Action::Event(event("request.resolved", json!({"id":id})))
            } else {
                Action::Ignore
            });
        }
        let req = &msg["request"];
        match req["subtype"].as_str() {
            Some("mcp_message") => self.mcp(id, req, active),
            Some("can_use_tool") if active => self.permission(id, req),
            _ => Ok(Action::Reply(
                json!({"type":"control_response","response":{"request_id":id,
                "subtype":"error","error":"Unsupported request"}}),
            )),
        }
    }
    pub fn complete(&mut self, id: &Value, result: &Value) -> Result<Value> {
        let key = id.as_str().ok_or_else(inactive)?;
        let p = self.pending.get(key).ok_or_else(inactive)?;
        let reply = respond(p, result)?;
        self.pending.remove(key);
        Ok(answer(key, reply))
    }
}
