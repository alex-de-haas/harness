//! Native children can be reported by the collaboration tools, by the
//! subAgentActivity stream, or both. Keep their first timeline identity.
use super::*;

#[derive(Default)]
pub(crate) struct Agents {
    children: HashMap<String, Value>,
    completed: HashMap<String, String>,
    lookups: HashMap<u64, (String, String)>,
    queued: Vec<(String, String)>,
}

fn update(agent: &Value) -> Value {
    json!({"type":"agent.updated","source":{
        "agentId":agent["agentId"], "parentAgentId":"root","parentToolCallId":agent["parentToolCallId"]
    },"data":{"agent":agent}})
}

fn retain(agent: &mut Value, key: &str, text: &str) {
    let end = text.floor_char_boundary(text.len().min(65_536));
    agent[key] = json!(&text[..end]);
    agent[format!("{key}Truncated")] = json!(end != text.len());
}

impl Agents {
    pub fn running(&self, thread: &str) -> bool {
        self.children
            .get(thread)
            .is_some_and(|child| child["state"] == "running")
    }

    fn child(&mut self, thread: &str, call: &str) -> Option<&mut Value> {
        if thread.is_empty()
            || thread.len() > 256
            || self.children.len() >= 128 && !self.children.contains_key(thread)
        {
            return None;
        }
        Some(self.children.entry(thread.into()).or_insert_with(|| {
            json!({
                "agentId":identifier("a",thread),"parentAgentId":"root","parentToolCallId":call,
                "state":"running","stopConfirmed":false
            })
        }))
    }

    pub(super) fn activity(&mut self, item: &Value) -> Option<Value> {
        let thread = item["agentThreadId"].as_str()?;
        let kind = item["kind"].as_str()?;
        let id = item["id"].as_str()?;
        if kind != "started" && !self.children.contains_key(thread) {
            return None;
        }
        if kind == "completed"
            && let Some(turn) = id.strip_prefix("subagent-completed-")
            && !turn.is_empty()
            && turn.len() <= 256
            && self.completed.get(thread).map(String::as_str) != Some(turn)
        {
            self.completed.insert(thread.to_owned(), turn.to_owned());
            self.queued.push((thread.to_owned(), turn.to_owned()));
        } else if matches!(kind, "started" | "interacted") {
            self.completed.remove(thread);
        }
        let agent = self.child(thread, &identifier("t", id))?;
        if let Some(path) = item["agentPath"]
            .as_str()
            .and_then(|s| s.strip_prefix("/root/"))
            && let Some(part) = path.rsplit('/').next()
            && !part.is_empty()
            && part.len() <= 128
            && part
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        {
            let display = part.replace(['-', '_'], " ");
            if !display.trim().is_empty() {
                agent["displayName"] = json!(display);
            }
        }
        match kind {
            "completed" => agent["state"] = json!("succeeded"),
            "started" | "interacted" => agent["state"] = json!("running"),
            "interrupted" if agent["state"] == "running" => agent["state"] = json!("unknown"),
            _ => {}
        }
        Some(update(agent))
    }

    pub(super) fn observe(&mut self, item: &Value, call: &str) -> Vec<Value> {
        let mut events = vec![];
        if item["tool"] == "spawnAgent" && item["status"] == "completed" {
            for id in item["receiverThreadIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if let Some(child) = self.child(id, call) {
                    if let Some(prompt) = item["prompt"].as_str() {
                        retain(child, "prompt", prompt);
                    }
                    events.push(update(child));
                }
            }
        }
        for (thread, state) in item["agentsStates"].as_object().into_iter().flatten() {
            let Some(child) = self.children.get_mut(thread) else {
                continue;
            };
            let status = match state["status"].as_str() {
                Some("completed") => "succeeded",
                Some("errored") => "failed",
                Some("running" | "pendingInit") => "running",
                _ if child["state"] == "running" => "unknown",
                _ => continue,
            };
            child["state"] = json!(status);
            if matches!(status, "succeeded" | "failed")
                && let Some(text) = state["message"].as_str()
            {
                retain(child, "response", text);
            }
            events.push(update(child));
        }
        events
    }

    pub async fn dispatch(&mut self, rpc: &mut Rpc) -> Result<()> {
        // Read-only metadata RPC. Never start, attach to, or resume a child.
        while self.lookups.len() < 8 {
            let Some((child, turn)) = self.queued.pop() else {
                break;
            };
            let id = rpc
                .send("thread/read", json!({"threadId":child,"includeTurns":true}))
                .await?;
            self.lookups.insert(id, (child, turn));
        }
        Ok(())
    }

    pub fn pending(&self) -> bool {
        !self.lookups.is_empty()
    }

    pub fn reply(&mut self, root: &str, message: &Value) -> Option<Value> {
        let (id, turn) = self.lookups.remove(&message["id"].as_u64()?)?;
        let thread = &message["result"]["thread"];
        if self.completed.get(&id) != Some(&turn)
            || thread["id"] != id
            || (!thread["parentThreadId"].is_null() && thread["parentThreadId"] != root)
            || thread["turns"].as_array()?.len() > 128
        {
            return None;
        }
        let active = thread["turns"]
            .as_array()?
            .iter()
            .find(|t| t["id"] == turn && t["status"] == "completed")?;
        let items = active["items"].as_array()?;
        let answer = items.iter().rev().find(|i| {
            i["type"] == "agentMessage" && i["delivery"] != "async" && i["phase"] == "final_answer"
        })?;
        let agent = self.children.get_mut(&id)?;
        retain(agent, "response", answer["text"].as_str()?);
        if agent["prompt"].is_null()
            && let Some(prompt) = items
                .iter()
                .find(|i| i["type"] == "userMessage")
                .and_then(|i| i["content"].as_array())
                .into_iter()
                .flatten()
                .find(|i| i["type"] == "text")
                .and_then(|i| i["text"].as_str())
        {
            retain(agent, "prompt", prompt);
        }
        Some(update(agent))
    }
}
