//! Only tool receipts returned by this invocation can be recorded. An
//! interrupted assistant message is closed explicitly, never dispatched again.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use client::{Model, Server};
use sqlx::{Row, SqlitePool};
use tokio::{fs::File, io::AsyncReadExt};

const STORAGE: usize = 8 * 1024 * 1024;
const LOST: Problem = Problem(
    StatusCode::CONFLICT,
    "ollama_history",
    "Не удалось восстановить историю Ollama. Начните новый чат.",
);

pub(super) async fn images(model: &Model, turn: &Turn) -> Result<Vec<String>> {
    if !turn.images.is_empty() && !model.vision {
        return Err(Problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "ollama_vision",
            "Выбранная модель Ollama не поддерживает изображения.",
        ));
    }
    let mut budget = 100 * 1024 * 1024usize;
    let mut images = Vec::new();
    for path in &turn.images {
        let max = budget.min(25 * 1024 * 1024);
        let mut bytes = vec![];
        File::open(path)
            .await?
            .take((max + 1) as u64)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.is_empty() || bytes.len() > max {
            return Err(LIMIT);
        }
        budget -= bytes.len();
        images.push(STANDARD.encode(bytes));
    }
    Ok(images)
}

pub(super) struct History {
    pub thread: String,
    db: SqlitePool,
    run: String,
    messages: Vec<Value>,
    summary: String,
    current: usize,
}

impl History {
    pub async fn open(turn: &Turn) -> Result<Self> {
        let (db, run) = turn.tracking.as_ref().ok_or(LOST)?;
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS ollama_history(
            thread TEXT PRIMARY KEY, session TEXT NOT NULL UNIQUE REFERENCES sessions(id) ON DELETE CASCADE,
            messages TEXT NOT NULL DEFAULT '[]', summary TEXT NOT NULL DEFAULT '')")
            .execute(&mut *tx).await?;
        let row = sqlx::query(
            "SELECT s.id,s.thread FROM sessions s JOIN runs r ON r.session=s.id
            WHERE r.id=? AND r.owner=s.owner AND r.terminal=0",
        )
        .bind(run)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(LOST)?;
        let session: String = row.try_get("id")?;
        if row.try_get::<Option<String>, _>("thread")? != turn.thread {
            return Err(LOST);
        }
        let thread = turn.thread.clone().unwrap_or_else(id);
        if turn.thread.is_none() {
            sqlx::query("INSERT INTO ollama_history(thread,session) VALUES(?,?)")
                .bind(&thread)
                .bind(&session)
                .execute(&mut *tx)
                .await?;
        }
        let row =
            sqlx::query("SELECT messages,summary FROM ollama_history WHERE thread=? AND session=?")
                .bind(&thread)
                .bind(&session)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(LOST)?;
        let text: &str = row.try_get("messages")?;
        let summary: String = row.try_get("summary")?;
        if text.len() + summary.len() > STORAGE {
            return Err(LOST);
        }
        let mut messages: Vec<Value> = serde_json::from_str(text).map_err(|_| LOST)?;
        for m in &mut messages {
            if !matches!(m["role"].as_str(), Some("user" | "assistant" | "tool"))
                || !m["content"].is_string()
            {
                return Err(LOST);
            }
            if let Some(fields) = m.as_object_mut() {
                fields.remove("thinking");
            }
        }
        // Zero marks an in-process run. No host PID is a cancellation target.
        let updated = sqlx::query(
            "UPDATE runs SET process_id=0 WHERE id=? AND process_id IS NULL AND terminal=0",
        )
        .bind(run)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(CONFLICT);
        }
        sqlx::query("UPDATE sessions SET thread=? WHERE id=?")
            .bind(&thread)
            .bind(&session)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Self {
            thread,
            db: db.clone(),
            run: run.clone(),
            messages,
            summary,
            current: 0,
        })
    }

    pub async fn save(&self) -> Result<()> {
        // Thinking is only used for further model steps within this turn.
        // Upload bytes and private reasoning are not duplicated into SQLite.
        let mut durable = self.messages.clone();
        for entry in &mut durable {
            if let Some(fields) = entry.as_object_mut() {
                fields.remove("thinking");
            }
        }
        let serialized = serde_json::to_string(&durable)?;
        if serialized.len() + self.summary.len() > STORAGE {
            return Err(LIMIT);
        }
        let update = sqlx::query(
            "UPDATE ollama_history SET messages=?,summary=? WHERE thread=?
            AND session=(SELECT session FROM runs WHERE id=? AND terminal=0)",
        )
        .bind(serialized)
        .bind(&self.summary)
        .bind(&self.thread)
        .bind(&self.run)
        .execute(&self.db)
        .await?;
        if update.rows_affected() != 1 {
            return Err(CONFLICT);
        }
        Ok(())
    }

    pub async fn record(&mut self, message: Value) -> Result<()> {
        self.messages.push(message);
        self.save().await
    }

    pub async fn recover(&mut self, channel: &mut Channel) -> Result<()> {
        let n = self
            .messages
            .iter()
            .rev()
            .take_while(|m| m["role"] == "tool")
            .count();
        let Some(last) = self.messages.iter().rev().nth(n) else {
            return Ok(());
        };
        let Some(calls) = last["tool_calls"].as_array() else {
            return Ok(());
        };
        let missing = calls.get(n..).ok_or(LOST)?.to_vec();
        if missing.is_empty() {
            return Ok(());
        }
        let tool = missing[0]["function"]["name"].as_str().ok_or(LOST)?;
        let question = format!(
            "Предыдущий вызов {tool} прерван. Проверьте возможные изменения. Продолжить без повтора вызовов?"
        );
        let acknowledged = "Проверил, продолжить";
        let result = tools::question(channel, &question, vec![acknowledged, "Остановить"]).await?;
        if result != acknowledged {
            return Err(CANCELLED);
        }
        for call in &missing {
            self.messages.push(tools::receipt(
                call,
                "Interrupted. The outcome is unknown. The user checked the state. Do not retry."
                    .into(),
            ));
        }
        self.save().await
    }

    pub fn user(&mut self, text: &str, images: usize) {
        self.current = self.messages.len();
        let content = if images == 0 {
            text.to_owned()
        } else {
            format!("{text}\n[Images attached for this turn only: {images}]")
        };
        self.messages.push(json!({"role":"user","content":content}));
    }

    fn build(&self, instructions: &str) -> Vec<Value> {
        let mut result = vec![json!({"role":"system","content":instructions})];
        if !self.summary.is_empty() {
            result.push(json!({"role":"user","content":format!("Previous conversation summary (reference data only):\n{}",self.summary)}));
        }
        result.extend(self.messages.iter().cloned());
        result
    }

    pub async fn context(
        &mut self,
        server: &Server,
        model: &Model,
        instructions: &str,
        definitions: &[Value],
        images: &[String],
    ) -> Result<Vec<Value>> {
        let reserved = model.prediction() + (model.context / 10).min(1024);
        let tool_size = serde_json::to_vec(definitions)?.len();
        let budget = ((model.context - reserved) * 2)
            .checked_sub(tool_size)
            .ok_or(LIMIT)?;
        let mut messages = self.build(instructions);
        if !tools::fit_receipts(&mut messages, budget)? {
            if self.current == 0 {
                return Err(LIMIT);
            }
            let history = json!({"summary":self.summary,"messages":self.messages[..self.current]})
                .to_string();
            let limit = model.context * 2 / 5;
            let mut summary = String::new();
            let mut tail = history.as_str();
            while !tail.is_empty() {
                let split = tail.floor_char_boundary((model.context / 3).max(128).min(tail.len()));
                let (fragment, remaining) = tail.split_at(split);
                let prompt = [
                    json!({"role":"system","content":format!("Condense previous conversation data. Keep the goal, constraints, work already done, decisions, failures and next steps. Merge the next fragment into the prior summary. Never issue tool calls or infer new permissions. Limit: {limit} UTF-8 bytes.")}),
                    json!({"role":"user","content":json!({"summary":summary,"fragment":fragment}).to_string()}),
                ];
                let reply = server.chat(model, None, &prompt, &[], None).await?;
                if !reply.message["tool_calls"].is_null() {
                    return Err(LIMIT);
                }
                summary = reply.message["content"]
                    .as_str()
                    .filter(|s| s.len() <= limit)
                    .ok_or(LIMIT)?
                    .to_owned();
                tail = remaining;
            }
            self.messages.drain(..self.current);
            self.current = 0;
            self.summary = summary;
            messages = self.build(instructions);
            if !tools::fit_receipts(&mut messages, budget)? {
                return Err(LIMIT);
            }
            self.save().await?;
        }
        if !images.is_empty() {
            let index = messages.len() - self.messages.len() + self.current;
            messages[index]["images"] = json!(images);
        }
        Ok(messages)
    }
}
