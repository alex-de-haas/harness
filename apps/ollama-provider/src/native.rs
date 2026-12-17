//! Ollama has no server-side thread. The adapter owns conversation state and
//! publishes the same turn, message and tool events as the CLI adapters.
pub use crate::protocol::{Command, Config, Turn};
use crate::{Problem, Result};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::time::Duration;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{sync::mpsc, time::timeout};
use uuid::Uuid;

mod client;
mod files;
mod history;
#[cfg(test)]
mod tests;
mod tools;

type Events = mpsc::Sender<Value>;
const LIMIT: Problem = Problem(
    StatusCode::UNPROCESSABLE_ENTITY,
    "ollama_limit",
    "Достигнут лимит контекста, ответа или вызовов инструментов Ollama. Сократите запрос.",
);
const INVALID: Problem = Problem(
    StatusCode::BAD_REQUEST,
    "ollama_input",
    "Проверьте выбранную модель, инструменты и вложения.",
);
const CANCELLED: Problem = Problem(
    StatusCode::CONFLICT,
    "ollama_cancelled",
    "Запуск остановлен.",
);
const CONFLICT: Problem = Problem(
    StatusCode::CONFLICT,
    "ollama_inactive",
    "Это действие недоступно для текущего запуска Ollama.",
);

fn id() -> String {
    Uuid::new_v4().to_string()
}
fn now() -> String {
    OffsetDateTime::now_utc().format(&Rfc3339).unwrap()
}

pub async fn models(config: Config) -> Result<Value> {
    let server = client::Server::new(&config)?;
    timeout(Duration::from_secs(60), server.catalog())
        .await
        .map_err(|_| {
            Problem(
                StatusCode::GATEWAY_TIMEOUT,
                "ollama_timeout",
                "Ollama не успела вернуть список моделей.",
            )
        })?
}

pub async fn usage(_config: Config) -> Value {
    let at = now();
    json!({"available":false,"observedAt":at,"data":{"state":"not_applicable","observedAt":at,"rows":[]}})
}

async fn send(events: &Events, kind: &str, data: Value) -> Result<()> {
    events
        .send(json!({"type":kind,"source":{"agentId":"root"},"data":data}))
        .await
        .map_err(|_| CANCELLED)
}

struct Channel {
    events: Events,
    commands: mpsc::Receiver<Command>,
}

impl Channel {
    // Drop an outstanding HTTP request on cancellation. Ollama cannot steer
    // an existing chat response. Reject stale or unsolicited replies too.
    async fn wait<T>(&mut self, future: impl Future<Output = Result<T>>) -> Result<T> {
        tokio::pin!(future);
        loop {
            tokio::select! {
                biased;
                command = self.commands.recv() => match command {
                    Some(Command::Cancel) | None => return Err(CANCELLED),
                    Some(Command::Steer {reply,..} | Command::Respond {reply,..}) => {
                        let _ = reply.send(Err(CONFLICT));
                    }
                },
                result = &mut future => return result,
            }
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let request = id();
        send(
            &self.events,
            "request",
            json!({"id":request,"method":method,"params":params}),
        )
        .await?;
        let deadline = tokio::time::sleep(Duration::from_secs(15 * 60));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = &mut deadline => return Err(Problem(StatusCode::REQUEST_TIMEOUT,
                    "ollama_tool_timeout","Время ожидания ответа истекло.")),
                command = self.commands.recv() => match command {
                    Some(Command::Cancel) | None => return Err(CANCELLED),
                    Some(Command::Respond {id,result,reply}) if id == request => {
                        let _ = reply.send(Ok(()));
                        return Ok(result);
                    }
                    Some(Command::Steer {reply,..} | Command::Respond {reply,..}) => {
                        let _ = reply.send(Err(CONFLICT));
                    }
                },
            }
        }
    }
}

async fn execute(config: &Config, turn: &Turn, channel: &mut Channel) -> Result<()> {
    if turn.approval != crate::accounts::ApprovalMode::User {
        return Err(INVALID);
    }
    let server = client::Server::new(config)?;
    let model = channel.wait(server.model(&turn.model)).await?;
    let think = model.think(turn.effort.as_deref())?;
    let mut tools = tools::Catalog::new(turn)?;
    let images = channel.wait(history::images(&model, turn)).await?;
    let mut history = history::History::open(turn).await?;
    send(
        &channel.events,
        "session.bound",
        json!({"threadId":history.thread}),
    )
    .await?;
    send(&channel.events, "turn.started", json!({"turnId":id()})).await?;
    history.recover(channel).await?;
    history.user(&turn.text, images.len());
    history.save().await?;

    let mut remaining = 64;
    for _ in 0..32 {
        let definitions = tools.definitions();
        let instructions = tools.instructions(&turn.instructions);
        let messages = channel
            .wait(history.context(&server, &model, &instructions, &definitions, &images))
            .await?;
        let message = id();
        let events = channel.events.clone();
        let reply = channel
            .wait(server.chat(
                &model,
                think.as_ref(),
                &messages,
                &definitions,
                Some((&events, &message)),
            ))
            .await?;
        let calls = reply.message["tool_calls"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if calls.len() > remaining {
            return Err(LIMIT);
        }
        remaining -= calls.len();
        let content = &reply.message["content"];
        history.record(reply.message.clone()).await?;
        if content != "" {
            send(
                &events,
                "message.completed",
                json!({"messageId":message,"role":"assistant","text":content}),
            )
            .await?;
        }
        if reply.input.is_some() || reply.output.is_some() {
            let total = reply
                .input
                .unwrap_or_default()
                .saturating_add(reply.output.unwrap_or_default());
            send(&events,"usage.updated",json!({"usage":{"inputTokens":reply.input,"outputTokens":reply.output,"totalTokens":total}})).await?;
        }
        if let Some(used) = reply.input {
            send(
                &events,
                "context.updated",
                json!({"usage":{"usedTokens":used,"maxTokens":model.context,
                "estimated":false,"observedAt":now()}}),
            )
            .await?;
        }
        if calls.is_empty() {
            return Ok(());
        }
        for call in &calls {
            // A discovery request in this batch cannot authorize another call
            // that was absent from the model's actual request.
            channel.wait(async { Ok(()) }).await?;
            let result = tools.call(channel, call, &definitions).await?;
            history.record(result).await?;
        }
    }
    Err(LIMIT)
}

pub async fn run(
    config: Config,
    turn: Turn,
    commands: mpsc::Receiver<Command>,
    events: Events,
) -> Result<()> {
    let mut channel = Channel { commands, events };
    let status = match execute(&config, &turn, &mut channel).await {
        Ok(()) => "succeeded",
        Err(e) if e.1 == CANCELLED.1 => "cancelled",
        Err(e) => return Err(e),
    };
    send(&channel.events, "turn.completed", json!({"status":status})).await
}
