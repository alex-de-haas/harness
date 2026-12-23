//! Ollama's native API. Metadata and NDJSON responses have independent bounds.
//! Tools are never dispatched until the entire stream has passed validation.
use super::*;
use futures_util::{StreamExt, stream};
use reqwest::{Client, Response};
use std::collections::BTreeSet;

const MAX_REPLY: usize = 2 * 1024 * 1024;
const INVALID: Problem = Problem(
    StatusCode::BAD_GATEWAY,
    "ollama_protocol",
    "Некорректный или незавершённый ответ Ollama.",
);
const UNSUPPORTED: Problem = Problem(
    StatusCode::UNPROCESSABLE_ENTITY,
    "ollama_model",
    "Выберите установленную локальную модель Ollama с поддержкой инструментов.",
);
const UNAVAILABLE: Problem = Problem(
    StatusCode::BAD_GATEWAY,
    "ollama_unavailable",
    "Проверьте адрес Ollama и доступность модели.",
);

pub(super) struct Server {
    base: String,
    client: Client,
    token: Option<String>,
}

pub(super) struct Model {
    pub name: String,
    pub context: usize,
    pub vision: bool,
    thinking: Vec<Value>,
    default: Option<Value>,
}

pub(super) struct Reply {
    pub message: Value,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub durations: Value,
}

fn candidate(name: &str, data: &Value) -> bool {
    let lower = name.to_ascii_lowercase();
    name.len() <= 256
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._/:-".contains(&c))
        && !lower.ends_with(":cloud")
        && !lower.ends_with("-cloud")
        && ["remote_host", "remote_model"]
            .iter()
            .all(|k| data[*k].is_null() || data[*k] == "")
}

fn effort(value: &Value) -> Option<String> {
    match value {
        Value::Bool(v) => Some(v.to_string()),
        Value::String(s)
            if (1..=32).contains(&s.len())
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)) =>
        {
            Some(s.clone())
        }
        _ => None,
    }
}

impl Model {
    pub fn prediction(&self) -> usize {
        (self.context / 4).min(4096)
    }

    pub fn think(&self, requested: Option<&str>) -> Result<Option<Value>> {
        let Some(id) = requested else {
            return Ok(self.default.clone());
        };
        self.thinking
            .iter()
            .find(|v| effort(v).as_deref() == Some(id))
            .cloned()
            .map(Some)
            .ok_or(Problem(
                StatusCode::BAD_REQUEST,
                "ollama_effort",
                "Модель Ollama не поддерживает выбранный режим рассуждений.",
            ))
    }
}

impl Server {
    pub fn new(config: &Config) -> Result<Self> {
        let endpoint = reqwest::Url::parse(&config.endpoint).map_err(|_| UNAVAILABLE)?;
        if !matches!(endpoint.scheme(), "http" | "https")
            || !endpoint.has_host()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
        {
            return Err(UNAVAILABLE);
        }
        let local = endpoint.host_str().is_some_and(|host| {
            host == "localhost"
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        });
        if !matches!(
            (config.auth.as_str(), config.api_key.is_some()),
            ("none", false) | ("api-key", true)
        ) || config.api_key.is_some() && endpoint.scheme() != "https" && !local
        {
            return Err(UNAVAILABLE);
        }
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(8))
            .build()?;
        Ok(Self {
            base: endpoint.as_str().trim_end_matches('/').to_owned(),
            client,
            token: config.api_key.clone(),
        })
    }

    async fn response(&self, route: &str, body: Option<&Value>, seconds: u64) -> Result<Response> {
        let url = format!("{}/api/{route}", self.base);
        let request = match body {
            Some(data) => self.client.post(url).json(data),
            None => self.client.get(url),
        };
        let request = match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        };
        let response = request
            .timeout(Duration::from_secs(seconds))
            .send()
            .await
            .map_err(|_| UNAVAILABLE)?;
        if !response.status().is_success() {
            return Err(UNAVAILABLE);
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_REPLY as u64)
        {
            return Err(INVALID);
        }
        Ok(response)
    }

    async fn metadata(&self, route: &str, body: Option<&Value>) -> Result<Value> {
        let mut response = self.response(route, body, 15).await?;
        let mut buffer = vec![];
        while let Some(chunk) = response.chunk().await? {
            if buffer.len() + chunk.len() > MAX_REPLY {
                return Err(INVALID);
            }
            buffer.extend_from_slice(&chunk);
        }
        let data: Value = serde_json::from_slice(&buffer).map_err(|_| INVALID)?;
        if !data.is_object() || !data["error"].is_null() {
            return Err(INVALID);
        }
        Ok(data)
    }

    async fn tags(&self) -> Result<BTreeSet<String>> {
        let result = self.metadata("tags", None).await?;
        let tags = result["models"]
            .as_array()
            .filter(|v| v.len() <= 200)
            .ok_or(INVALID)?;
        let mut names = BTreeSet::new();
        for entry in tags {
            if let Some(name) = entry["name"].as_str().filter(|s| candidate(s, entry)) {
                names.insert(name.to_owned());
            }
        }
        Ok(names)
    }

    async fn show(&self, name: &str) -> Result<Model> {
        let result = self.metadata("show", Some(&json!({"model":name}))).await?;
        let caps = result["capabilities"].as_array().ok_or(UNSUPPORTED)?;
        let supports = |cap: &str| caps.iter().any(|v| v == cap);
        if !candidate(name, &result) || !supports("tools") || !supports("completion") {
            return Err(UNSUPPORTED);
        }
        let context = result["model_info"]
            .as_object()
            .into_iter()
            .flat_map(|o| o.iter())
            .filter(|(k, _)| k.ends_with(".context_length"))
            .filter_map(|(_, n)| n.as_u64().filter(|n| *n > 0))
            .min()
            .unwrap_or(8192)
            .min(32768) as usize;
        let thinking: Vec<_> = result["thinking"]["values"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|value| effort(value).is_some())
            .cloned()
            .collect();
        let default = result["thinking"]
            .get("default")
            .filter(|v| thinking.contains(v))
            .cloned();
        Ok(Model {
            name: name.into(),
            context,
            vision: supports("vision"),
            thinking,
            default,
        })
    }

    pub async fn model(&self, name: &str) -> Result<Model> {
        // Recheck the selected model at run time, including on resume.
        if !self.tags().await?.contains(name) {
            return Err(UNSUPPORTED);
        }
        self.show(name).await
    }

    pub async fn catalog(&self) -> Result<Value> {
        let names = self.tags().await?;
        let mut queue = stream::iter(names)
            .map(|name| async move {
                match self.show(&name).await {
                    Ok(m) => json!({"id":name,"name":name,
                    "reasoningEfforts":m.thinking.iter().filter_map(effort).collect::<Vec<_>>(),
                    "defaultReasoningEffort":m.default.as_ref().and_then(effort)}),
                    Err(e) => {
                        json!({"id":name,"name":name,"reasoningEfforts":[],"unavailableReason":e.2})
                    }
                }
            })
            .buffered(4);
        let mut models = vec![];
        while let Some(model) = queue.next().await {
            models.push(model);
        }
        let default = models
            .iter()
            .find(|m| m["unavailableReason"].is_null())
            .map(|m| &m["id"]);
        Ok(json!({"models":models,"defaultModel":default}))
    }

    pub async fn chat(
        &self,
        model: &Model,
        think: Option<&Value>,
        messages: &[Value],
        tools: &[Value],
        output: Option<(&Events, &str)>,
    ) -> Result<Reply> {
        let mut request = json!({"model":model.name,"messages":messages,"tools":tools,"stream":true,
            "options":{"num_ctx":model.context,"num_predict":model.prediction()}});
        if let Some(v) = think {
            request["think"] = v.clone();
        }
        let mut response = self.response("chat", Some(&request), 300).await?;
        let mut data = Accumulator::default();
        let mut bytes = 0;
        let mut partial = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            bytes += chunk.len();
            if bytes > MAX_REPLY {
                return Err(INVALID);
            }
            for slice in chunk.split_inclusive(|c| *c == b'\n') {
                partial.extend_from_slice(slice);
                if partial.last() == Some(&b'\n') {
                    data.frame(&partial, &model.name, output).await?;
                    partial.clear();
                }
            }
        }
        data.frame(&partial, &model.name, output).await?;
        data.finish()
    }
}

#[derive(Default)]
struct Accumulator {
    text: String,
    thinking: String,
    calls: Vec<Value>,
    done: bool,
    input: Option<u64>,
    output: Option<u64>,
    durations: Value,
}

impl Accumulator {
    async fn frame(
        &mut self,
        line: &[u8],
        model: &str,
        output: Option<(&Events, &str)>,
    ) -> Result<()> {
        if line.iter().all(u8::is_ascii_whitespace) {
            return Ok(());
        }
        let frame: Value = serde_json::from_slice(line).map_err(|_| INVALID)?;
        if self.done
            || !frame.is_object()
            || !frame["error"].is_null()
            || frame.get("model").is_some_and(|v| v != model)
            || frame.get("done").is_some_and(|v| !v.is_boolean())
        {
            return Err(INVALID);
        }
        let message = &frame["message"];
        if !message.is_null()
            && (!message.is_object() || message.get("role").is_some_and(|v| v != "assistant"))
        {
            return Err(INVALID);
        }
        if let Some(content) = message.get("content") {
            let text = content.as_str().ok_or(INVALID)?;
            if !text.is_empty() {
                if let Some((events, id)) = output {
                    if self.text.is_empty() {
                        send(
                            events,
                            "message.started",
                            json!({"messageId":id,"role":"assistant","text":""}),
                        )
                        .await?;
                    }
                    send(events, "message.delta", json!({"messageId":id,"text":text})).await?;
                }
                self.text.push_str(text);
            }
        }
        if let Some(thought) = message.get("thinking") {
            self.thinking.push_str(thought.as_str().ok_or(INVALID)?);
        }
        if let Some(calls) = message.get("tool_calls") {
            for call in calls.as_array().ok_or(INVALID)? {
                let function = &call["function"];
                let name = function["name"]
                    .as_str()
                    .filter(|n| (1..=200).contains(&n.len()))
                    .ok_or(INVALID)?;
                if self.calls.len() >= 32 || !function["arguments"].is_object() {
                    return Err(INVALID);
                }
                let mut value = json!({"function":{"name":name,"arguments":function["arguments"]}});
                if let Some(id) = call["id"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                {
                    if self.calls.iter().any(|call| call["id"] == id) {
                        return Err(INVALID);
                    }
                    value["id"] = json!(id);
                }
                self.calls.push(value);
            }
        }
        if frame["done"] == true {
            if !frame["done_reason"].is_null() && frame["done_reason"] != "stop" {
                return Err(LIMIT);
            }
            self.done = true;
            self.input = frame["prompt_eval_count"].as_u64();
            self.output = frame["eval_count"].as_u64();
            self.durations = json!({});
            for (field, key) in [
                ("total_duration", "durationNs"),
                ("load_duration", "loadNs"),
                ("prompt_eval_duration", "promptEvalNs"),
                ("eval_duration", "evalNs"),
            ] {
                if let Some(ns) = frame[field].as_u64() {
                    self.durations[key] = json!(ns);
                }
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<Reply> {
        if !self.done || (self.calls.is_empty() && self.text.trim().is_empty()) {
            return Err(INVALID);
        }
        let mut message = json!({"role":"assistant","content":self.text});
        if !self.calls.is_empty() {
            message["tool_calls"] = self.calls.into();
        }
        if !self.thinking.is_empty() {
            message["thinking"] = self.thinking.into();
        }
        Ok(Reply {
            message,
            input: self.input,
            output: self.output,
            durations: self.durations,
        })
    }
}
