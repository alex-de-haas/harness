//! Agent v2 asynchronous questions. Never send the display text as a prompt.
//! The provider chooses the run ID when it accepts the exact structured reply.
use super::*;
use auth::Actor;
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

fn stale() -> Problem {
    conflict("Вопрос изменился или больше недоступен для ответа.")
}

fn display(question: &Value, response: &Value) -> Result<String> {
    if question["kind"] == "approval" {
        return Ok(match response["decision"].as_str() {
            Some("allow") => "Разрешить",
            Some("deny") => "Отклонить",
            _ => return Err(bad()),
        }
        .into());
    }
    let questions = question["questions"].as_array().ok_or_else(bad)?;
    let answers = response["answers"].as_object().ok_or_else(bad)?;
    if questions.is_empty()
        || answers
            .keys()
            .any(|id| !questions.iter().any(|q| q["id"] == *id))
    {
        return Err(bad());
    }
    let mut lines = vec![];
    for q in questions {
        let id = q["id"].as_str().ok_or_else(bad)?;
        let Some(answer) = answers.get(id) else {
            if q["required"] == false {
                continue;
            }
            return Err(bad());
        };
        let values = answer
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(answer));
        if values.is_empty() || values.len() > 128 || (q["multiple"] != true && values.len() != 1) {
            return Err(bad());
        }
        let mut labels = vec![];
        for value in values {
            let text = value
                .as_str()
                .filter(|s| !s.trim().is_empty() && s.len() <= 65536)
                .ok_or_else(bad)?;
            let option = q["options"]
                .as_array()
                .and_then(|opts| opts.iter().find(|o| o["id"] == text));
            if option.is_none() && q["allowText"] == false {
                return Err(bad());
            }
            let label = match option.and_then(|o| o["label"].as_str()) {
                Some(label)
                    if q["options"].as_array().is_some_and(|options| {
                        options.iter().filter(|o| o["label"] == label).count() > 1
                    }) =>
                {
                    format!("{label} [{text}]")
                }
                Some(label) => label.to_owned(),
                None => text.to_owned(),
            };
            if labels.contains(&label) {
                return Err(bad());
            }
            labels.push(label);
        }
        lines.push(format!(
            "{}\n{}",
            q["text"].as_str().unwrap_or(id),
            labels.join(", ")
        ));
    }
    Ok(if lines.is_empty() {
        "Без ответа".into()
    } else {
        lines.join("\n\n")
    })
}

// Closing an asynchronous question never answers, cancels or resumes the run.
// The insert and eligibility check are one write, serialized with enqueue.
pub async fn dismiss(db: &SqlitePool, actor: &Actor, chat: &str, body: &Value) -> Result<()> {
    let run = api::field(body, "runId", 36)?;
    let generation = api::field(body, "generation", 256)?;
    let decision = api::field(body, "decisionId", 256)?;
    let revision = api::field(body, "decisionRevision", 256)?;
    let closed = sqlx::query(
        "INSERT INTO dismissed_questions(source,generation,decision,revision)
         SELECT d.id,d.generation,d.item->>'id',d.item->>'revision'
         FROM open_decisions d JOIN chats c ON c.id=d.chat
         WHERE c.owner=? AND d.chat=? AND d.id=? AND d.generation=?
           AND d.item->>'id'=? AND d.item->>'revision'=?
           AND d.item->>'kind'='question' AND (d.item->>'delivery'='next_turn'
             OR (d.item->>'delivery'='continue_run' AND json_type(d.item,'$.isBlocking')='false'))",
    )
    .bind(&actor.user)
    .bind(chat)
    .bind(run)
    .bind(generation)
    .bind(decision)
    .bind(revision)
    .execute(db)
    .await?;
    if closed.rows_affected() == 0 {
        // A second tab or a retry after a lost response may have already closed it.
        let already_closed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM dismissed_questions h
             JOIN jobs j ON j.id=h.source JOIN chats c ON c.id=j.chat
             WHERE c.owner=? AND c.id=? AND h.source=? AND h.generation=? AND h.decision=? AND h.revision=?)",
        )
        .bind(&actor.user)
        .bind(chat)
        .bind(run)
        .bind(generation)
        .bind(decision)
        .bind(revision)
        .fetch_one(db)
        .await?;
        if !already_closed {
            return Err(conflict(
                "Вопрос изменился или его нельзя закрыть без ответа.",
            ));
        }
    }
    Ok(())
}

pub async fn check_open(
    db: &mut SqliteConnection,
    from: &str,
    question: &Value,
    body: &Value,
) -> Result<()> {
    if question["kind"] == "question"
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM dismissed_questions
         WHERE source=? AND generation=? AND decision=? AND revision=?)",
        )
        .bind(from)
        .bind(api::field(body, "generation", 256)?)
        .bind(api::field(body, "decisionId", 256)?)
        .bind(api::field(body, "decisionRevision", 256)?)
        .fetch_one(&mut *db)
        .await?
    {
        return Err(conflict("Вопрос уже закрыт без ответа."));
    }
    Ok(())
}

pub async fn enqueue(
    db: &mut SqliteConnection,
    actor: &Actor,
    source: &SqliteRow,
    question: &Value,
    request: &str,
    body: &Value,
) -> Result<()> {
    let chat = source.get::<&str, _>("chat");
    let from = source.get::<&str, _>("id");
    let generation = api::field(body, "generation", 256)?;
    let decision = api::field(body, "decisionId", 256)?;
    let revision = api::field(body, "decisionRevision", 256)?;
    let response = &body["response"];
    let text = display(question, response)?;
    let existing: Option<(String, String)> = sqlx::query_as(
        "SELECT request,response FROM decision_replies
        WHERE source=? AND generation=? AND decision=? AND revision=?",
    )
    .bind(from)
    .bind(generation)
    .bind(decision)
    .bind(revision)
    .fetch_optional(&mut *db)
    .await?;
    if let Some((old, saved)) = existing {
        if old == request && read_json(&saved)? == *response {
            return Ok(());
        }
        return Err(conflict("Ответ на этот вопрос уже отправлен."));
    }
    let switching: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE chat=?
        AND state IN ('queued','starting','running','stopping') AND id<>?
        AND (selection<>? OR context LIKE 'fresh:%' OR state='stopping'))",
    )
    .bind(chat)
    .bind(from)
    .bind(source.get::<&str, _>("selection"))
    .fetch_one(&mut *db)
    .await?;
    if switching {
        return Err(conflict(
            "Запланирована смена сессии. Отмените её в очереди, чтобы ответить этому агенту.",
        ));
    }
    areas::check_submit(db, &actor.user, chat, false, &Value::Null).await?;
    let job = id();
    // Inherit exactly this installation and native session. No fresh-session fallback.
    let inserted = sqlx::query(
        "INSERT INTO jobs(id,chat,selection,text,context,state,reason,session_id,binding)
        SELECT ?,chat,selection,?,'none','queued','Ответ на вопрос агента',session_id,binding
        FROM jobs WHERE id=? AND session_id IS NOT NULL AND binding IS NOT NULL",
    )
    .bind(&job)
    .bind(text)
    .bind(from)
    .execute(&mut *db)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(stale());
    }
    sqlx::query(
        "INSERT INTO decision_replies(job,source,decision,revision,generation,request,response)
        VALUES(?,?,?,?,?,?,?)",
    )
    .bind(job)
    .bind(from)
    .bind(decision)
    .bind(revision)
    .bind(generation)
    .bind(request)
    .bind(response.to_string())
    .execute(&mut *db)
    .await?;
    sqlx::query("UPDATE chats SET updated=? WHERE id=?")
        .bind(now())
        .bind(chat)
        .execute(db)
        .await?;
    Ok(())
}

pub fn is_reply(row: &SqliteRow) -> bool {
    row.get::<Option<&str>, _>("source").is_some()
}

pub fn input(row: &SqliteRow) -> Value {
    if let Some(run) = row.get::<Option<&str>, _>("source") {
        json!({"decisionResponseRef":{"runId":run,"requestId":row.get::<&str,_>("request")}})
    } else {
        json!({"text":row.get::<&str,_>("text")})
    }
}

pub fn check_session(row: &SqliteRow, session: &Value) -> Result<()> {
    if session["nativeState"] != "available"
        || !session["activeRun"].is_null()
        || session["ref"]["id"] != row.get::<&str, _>("session_id")
        || session["configurationRevision"]
            != row
                .get::<Option<&str>, _>("configuration")
                .ok_or_else(stale)?
        || row.get::<Option<&str>, _>("current_session") != row.get("session_id")
        || row.get::<Option<&str>, _>("current_binding") != row.get("binding")
        || row.get::<&str, _>("current_selection") != row.get::<&str, _>("selection")
    {
        return Err(conflict(
            "Сессия или настройки агента изменились. Ответ не передан.",
        ));
    }
    Ok(())
}

pub async fn prepare_area(
    app: &App,
    actor: &Actor,
    row: &SqliteRow,
    command: &mut Value,
) -> Result<()> {
    // A run can have created a workspace via MCP after admission. Preserve
    // its original working directory even when that area is now linked.
    let Some(raw) = row.get::<Option<&str>, _>("original_resources") else {
        return Ok(());
    };
    let resources = read_json(raw)?;
    if resources.as_array().is_some_and(|v| !v.is_empty()) {
        areas::prepare(app, actor, row.get("chat"), command).await?;
        check_resources(&resources, command)?;
    }
    Ok(())
}

// The first worktree is the working directory. Refresh resource revisions
// without silently redirecting an answer to different code.
pub fn check_resources(original: &Value, command: &mut Value) -> Result<()> {
    let old = original.as_array().map(Vec::as_slice).unwrap_or_default();
    let new = command["resources"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let changed = || conflict("Список рабочих копий изменился. Ответ не передан.");
    if old.len() != new.len() {
        return Err(changed());
    }
    if !old.is_empty() {
        let ordered = old
            .iter()
            .map(|r| {
                new.iter()
                    .find(|v| v["id"] == r["id"] && v["kind"] == r["kind"])
                    .cloned()
                    .ok_or_else(changed)
            })
            .collect::<Result<Vec<_>>>()?;
        command["resources"] = Value::Array(ordered);
    }
    Ok(())
}

// Terminal jobs are no longer polled. A question may have expired or been
// answered elsewhere. Refresh only the questions, preserving the transcript.
async fn refresh_pending(app: &App, row: &SqliteRow, questions: &[Value]) -> Result<()> {
    let remaining: Vec<_> = questions
        .iter()
        .filter(|q| q["delivery"] == "next_turn")
        .collect();
    sqlx::query(
        "UPDATE jobs SET snapshot=json_set(snapshot,'$.pending',json(?)),pending=?
        WHERE id=? AND state='succeeded' AND snapshot->>'generation'=?",
    )
    .bind(json!(remaining).to_string())
    .bind(remaining.len() as i64)
    .bind(row.get::<&str, _>("source"))
    .bind(row.get::<&str, _>("generation"))
    .execute(&app.db)
    .await?;
    Ok(())
}

async fn remove_superseded(app: &App, row: &SqliteRow, control: &Value) -> Result<()> {
    let saved: String =
        sqlx::query_scalar("SELECT json_extract(snapshot,'$.pending') FROM jobs WHERE id=?")
            .bind(row.get::<&str, _>("source"))
            .fetch_one(&app.db)
            .await?;
    let mut items = read_json(&saved)?;
    let questions = items.as_array_mut().ok_or_else(bad)?;
    questions.retain(|q| {
        q["id"] != control["decisionId"] || q["revision"] != control["decisionRevision"]
    });
    refresh_pending(app, row, questions).await
}

pub async fn reserve(app: &App, agent: &hosty_app::Agent, row: &SqliteRow) -> Result<()> {
    let job = row.get::<&str, _>("id");
    let source = row.get::<&str, _>("source");
    let generation = row.get::<&str, _>("generation");
    let request = row.get::<&str, _>("request");
    let control = if let Some(saved) = row.get::<Option<&str>, _>("control") {
        read_json(saved)?
    } else {
        let sid = row.get::<&str, _>("session_id");
        let decision = row.get::<&str, _>("decision");
        let rev = row.get::<&str, _>("decision_rev");
        let current = agent.run(source).await?;
        if recovery::uncertain(&current) {
            return Err(providers::unavailable());
        }
        if current["ref"]["id"] != source
            || current["generation"] != generation
            || current["sessionId"] != sid
            || current["stopConfirmed"] != true
            || !current["revision"].is_string()
        {
            return Err(stale());
        }
        let questions = current["pending"]
            .as_array()
            .ok_or_else(providers::unavailable)?;
        if !questions
            .iter()
            .any(|q| q["id"] == decision && q["revision"] == rev && q["delivery"] == "next_turn")
        {
            refresh_pending(app, row, questions).await?;
            return Err(stale());
        }
        check_session(row, &agent.session(sid).await?)?;
        let body = json!({"requestId":request,"decisionId":decision,"decisionRevision":rev,
            "expectedRevision":current["revision"],"expectedGeneration":generation,
            "response":read_json(row.get("response"))?});
        // Write ahead of POST. A lost receipt must be recovered by replaying
        // identical bytes even if the source revision has since advanced.
        if sqlx::query(
            "UPDATE decision_replies SET control=? WHERE job=? AND EXISTS(
              SELECT 1 FROM jobs WHERE id=? AND state='starting')",
        )
        .bind(body.to_string())
        .bind(job)
        .bind(job)
        .execute(&app.db)
        .await?
        .rows_affected()
            == 0
        {
            return Ok(());
        }
        body
    };
    let receipt = match agent.respond(source, &control).await {
        Ok(receipt) => receipt,
        Err(e)
            if matches!(
                e.code(),
                "decision_response_exists" | "stale_decision" | "run_fenced"
            ) =>
        {
            remove_superseded(app, row, &control).await?;
            return Err(stale());
        }
        // A subsequent denial by Core cannot prove that the first POST
        // didn't reserve a run. Keep its exact identity for reconciliation.
        Err(e) if e.status() == Some(403) && row.get::<Option<&str>, _>("control").is_some() => {
            return Err(providers::unavailable());
        }
        Err(e) => return Err(e.into()),
    };
    let next = &receipt["continuation"];
    if receipt["requestId"] != request
        || receipt["generation"] != generation
        || receipt["run"]["id"] != source
    {
        return Err(providers::unavailable());
    }
    if receipt["state"] == "superseded" || next["state"] == "superseded" {
        remove_superseded(app, row, &control).await?;
        return Err(stale());
    }
    if receipt["state"] == "rejected" {
        return Err(conflict(
            "Провайдер отклонил ответ. Проверьте выбранные варианты.",
        ));
    }
    let binding = read_json(row.get("binding"))?;
    let provider = &binding["provider"];
    if receipt["state"] != "applied"
        || next["state"] != "awaiting_authorization"
        || ["appId", "installationId", "key", "implementationId"]
            .iter()
            .any(|k| next["run"]["provider"][*k] != provider[*k])
    {
        return Err(providers::unavailable());
    }
    let reserved = next["run"]["id"]
        .as_str()
        .filter(|s| Uuid::parse_str(s).is_ok())
        .ok_or_else(providers::unavailable)?;
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query("UPDATE decision_replies SET reserved=1 WHERE job=?")
        .bind(job)
        .execute(&mut *tx)
        .await?;
    // Only the decision row references this placeholder, no command has
    // been prepared yet. Preserve the queue sequence and a concurrent Stop.
    sqlx::query("UPDATE jobs SET id=?,retry_at=0 WHERE id=? AND state IN ('starting','stopping')")
        .bind(reserved)
        .bind(job)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    app.wake.notify_one();
    Ok(())
}
