//! A manual retry is a new, interactive submission. The old command, grants
//! and provider run ID are never replayed. A lost receipt for this POST uses
//! the normal per-owner request ID, just like sending an ordinary message.
use super::*;

pub(super) const UNSENT: &str = "Сообщение не отправлено.";

pub(super) const FAILED: &str = "Провайдер завершил запуск с ошибкой";

fn known_effects(s: &Value) -> bool {
    s["writerScopeClosed"] == true
        && s["effects"]["certainty"] == "known"
        && s["effects"]["unresolvedCallIds"]
            .as_array()
            .is_some_and(Vec::is_empty)
}

// A stop can precede native delivery. Require evidence in this run's own
// snapshot before suggesting a follow-up that relies on the original prompt.
fn worked_on_prompt(s: &Value) -> bool {
    if [&s["deliveryOutcome"], &s["result"]["error"]["delivery"]]
        .iter()
        .any(|v| matches!(v.as_str(), Some("not_sent" | "unknown")))
    {
        return false;
    }
    let present = |v: &Value| v.as_str().is_some_and(|text| !text.trim().is_empty());
    entries(s, "messages")
        .any(|m| recovery::root(m) && m["role"] == "assistant" && present(&m["text"]))
        || entries(s, "tools")
            .any(|t| recovery::root(t) && present(&t["id"]) && present(&t["name"]))
}

// Only public codes identify an automatic stop. Never display raw provider
// messages or treat this as proof the original command was not delivered.
fn automatic_reason(s: &Value) -> Option<&'static str> {
    Some(match s["result"]["error"]["code"].as_str()? {
        "agent_access_revoked" => "Core отказал агенту в продолжении работы.",
        "agent_authorization_unavailable" => "Не удалось проверить доступ агента в Core.",
        "agent_workspace_access_revoked" => "Агент потерял доступ к рабочей области.",
        "agent_workspace_unavailable" => "Не удалось подтвердить активность рабочей области.",
        _ => return None,
    })
}

// A queued message or a live input is not a newer provider run. Check the
// latest run again inside the send transaction, including for stale clients.
pub(super) async fn automatic_stop(
    db: &mut sqlx::SqliteConnection,
    chat: &str,
) -> Result<Option<Value>> {
    let snapshot = sqlx::query_scalar::<_, String>(
        "SELECT j.snapshot FROM chats c JOIN jobs j ON j.seq=(
            SELECT max(seq) FROM jobs WHERE chat=c.id AND state!='queued'
              AND NOT EXISTS(SELECT 1 FROM live_inputs WHERE job=jobs.id))
         WHERE c.id=? AND c.paused=1 AND j.state IN ('cancelled','failed')
           AND j.stop_id IS NULL AND j.snapshot IS NOT NULL AND j.state=j.snapshot->>'state'",
    )
    .bind(chat)
    .fetch_optional(db)
    .await?;
    let Some(snapshot) = snapshot else {
        return Ok(None);
    };
    let s = read_json(&snapshot)?;
    if s["stopConfirmed"] != true || s["phase"] != "terminal" || s["freshness"] != "current" {
        return Ok(None);
    }
    let safe = known_effects(&s) && worked_on_prompt(&s);
    Ok(automatic_reason(&s).map(|reason| json!({"reason":reason,"canContinue":safe})))
}

fn not_sent(s: &Value) -> bool {
    s["state"] == "failed"
        && s["phase"] == "terminal"
        && s["freshness"] == "current"
        && s["result"]["status"] == "failed"
        && s["result"]["text"].is_null()
        && s["historyPartial"] != true
        && s["coverage"]["messages"] != "truncated"
        && s["coverage"]["tools"] != "truncated"
        && s["result"]["error"]["delivery"] == "not_sent"
        && (s["deliveryOutcome"].is_null() || s["deliveryOutcome"] == "not_sent")
        && s["stopConfirmed"] == true
        && known_effects(s)
        && automatic_reason(s).is_none()
        && ["messages", "tools", "outputs", "pending", "agents"]
            .iter()
            .all(|key| s[*key].is_null() || s[*key].as_array().is_some_and(Vec::is_empty))
}

// Do not forward arbitrary provider errors, URLs or response bodies to the UI.
pub(crate) fn reason(s: &Value) -> Option<String> {
    if !not_sent(s) {
        return None;
    }
    let error = &s["result"]["error"];
    let stage = match error["stage"].as_str() {
        Some("admit") => "подтвердить запуск в Core",
        Some("account") => "проверить подключение",
        Some("directory") => "подготовить рабочий каталог",
        Some("skills") => "загрузить инструкции и навыки",
        Some("workspace.resolve") => "получить рабочую копию",
        Some("workspace.lease") => "получить доступ к рабочей копии",
        Some("mcp") => "подключить инструменты MCP",
        Some("attachments") => "подготовить вложения",
        Some("model") => "подготовить модель",
        Some("native.start") => "запустить сессию агента",
        _ => "подготовить запуск",
    };
    let detail = match error["code"].as_str() {
        Some("startup_timeout") => " Истекло время ожидания.",
        Some("startup_transport") => " Соединение прервалось.",
        Some("core_rejected") => " Core отклонил запрос.",
        Some("invalid_response") => " Сервис вернул некорректный ответ.",
        _ => "",
    };
    let mut reason = format!("Не удалось {stage}.{detail}");
    if matches!(
        error["code"].as_str(),
        Some("core_rejected" | "mcp_discovery_rejected")
    ) && let Some(status) = error["httpStatus"]
        .as_u64()
        .filter(|n| (400..=599).contains(n))
    {
        reason.push_str(&format!(" Код HTTP {status}."));
    }
    match error["attempts"].as_u64() {
        Some(2) => reason.push_str(" Сделано две попытки."),
        Some(3) => reason.push_str(" Сделано три попытки."),
        _ => {}
    }
    Some(reason)
}

pub(crate) fn problem(s: &Value) -> String {
    if let Some(first) = s["effects"]["unresolvedCallIds"]
        .as_array()
        .and_then(|ids| ids.first())
    {
        let name = entries(s, "tools")
            .find(|t| first.is_string() && t["id"] == *first)
            .and_then(|t| t["name"].as_str())
            .map(|name| {
                name.strip_prefix("mcp_")
                    .and_then(|rest| rest.split_once("__"))
                    .map_or(name, |(_, tool)| tool)
            })
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 128
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
            .map(|s| format!(" «{s}»"))
            .unwrap_or_default();
        format!(
            "Результат вызова инструмента{name} неизвестен. Очередь приостановлена. Проверьте изменения перед продолжением."
        )
    } else if s["deliveryOutcome"] == "unknown" {
        "Провайдер остановился без подтверждения результата. Проверьте изменения перед повторной отправкой.".into()
    } else if not_sent(s) {
        UNSENT.into()
    } else {
        FAILED.into()
    }
}

// Use the same eligibility check for history and the POST. Recheck it under
// BEGIN IMMEDIATE so two clients with different request IDs cannot both win.
// Never turn an external grant, delegation or decision into a browser prompt.
pub(super) async fn candidate(
    db: &mut sqlx::SqliteConnection,
    owner: &str,
    chat: &str,
) -> Result<Option<SqliteRow>> {
    let row = sqlx::query(
        "SELECT j.id,j.text,j.selection,j.context,j.snapshot
         FROM chats c JOIN jobs j ON j.seq=(SELECT max(seq) FROM jobs WHERE chat=c.id)
         WHERE c.owner=? AND c.id=? AND c.paused=1 AND j.state='failed' AND j.snapshot IS NOT NULL
           AND j.stop_id IS NULL AND j.selection=c.selection AND j.session_id=c.session_id AND j.binding=c.binding
           AND j.command->>'$.input.text'=j.text
           AND NOT EXISTS(SELECT 1 FROM jobs WHERE chat=c.id AND state IN ('queued','starting','running','stopping'))
           AND NOT EXISTS(SELECT 1 FROM outputs WHERE job=j.id)
           AND NOT EXISTS(SELECT 1 FROM live_inputs WHERE job=j.id)
           AND NOT EXISTS(SELECT 1 FROM decision_replies WHERE job=j.id)
           AND NOT EXISTS(SELECT 1 FROM external_launches WHERE job=j.id)
           AND NOT EXISTS(SELECT 1 FROM delegated_chats WHERE job=j.id)
           AND NOT EXISTS(SELECT 1 FROM area_chats m JOIN areas a ON a.id=m.area WHERE m.chat=c.id
               AND (a.completed=1 OR a.deletion IS NOT NULL OR a.preparing IS NOT NULL
                    OR EXISTS(SELECT 1 FROM area_workflows WHERE area=a.id)))",
    )
    .bind(owner)
    .bind(chat)
    .fetch_optional(db)
    .await?;
    if let Some(row) = row {
        let snapshot = read_json(row.get("snapshot"))?;
        if not_sent(&snapshot) && snapshot["result"]["error"]["retryable"] == true {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

pub(super) async fn send(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param((chat, source)): Param<(String, String)>,
    Json(body): Json<Value>,
) -> Reply {
    if body.as_object().is_none_or(|o| o.len() != 1) {
        return Err(bad());
    }
    enqueue(app, actor, Some(chat), body, Origin::Retry(&source)).await
}

pub(super) async fn original(
    db: &mut sqlx::SqliteConnection,
    owner: &str,
    chat: &str,
    source: &str,
) -> Result<Value> {
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM jobs j JOIN chats c ON c.id=j.chat WHERE j.id=? AND c.id=? AND c.owner=?)",
    )
    .bind(source)
    .bind(chat)
    .bind(owner)
    .fetch_one(&mut *db)
    .await?;
    if !exists {
        return Err(missing());
    }
    let row = candidate(db, owner, chat)
        .await?
        .filter(|row| row.get::<&str, _>("id") == source)
        .ok_or_else(|| {
            conflict("Повторная отправка недоступна. Обновите чат и проверьте очередь.")
        })?;
    let mut body = read_json(row.get("selection"))?;
    let mode = row.get::<&str, _>("context");
    body["text"] = json!(row.get::<&str, _>("text"));
    body["context"] = json!(mode.strip_prefix("fresh:").unwrap_or(mode));
    body["freshSession"] = json!(mode.starts_with("fresh:"));
    Ok(body)
}

pub(super) async fn bind(db: &mut sqlx::SqliteConnection, job: &str, source: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO message_retries(job,source)
         VALUES(?,coalesce((SELECT source FROM message_retries WHERE job=?),?))",
    )
    .bind(job)
    .bind(source)
    .bind(source)
    .execute(&mut *db)
    .await?;
    sqlx::query("INSERT INTO input_apps(job,apps) SELECT ?,apps FROM input_apps WHERE job=?")
        .bind(job)
        .bind(source)
        .execute(db)
        .await?;
    Ok(())
}
