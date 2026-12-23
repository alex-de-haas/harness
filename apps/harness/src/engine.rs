use super::*;
use auth::Actor;
use sqlx::{Row, sqlite::SqliteRow};

// Normal jobs use the owner's interactive grant. External openings survive
// restarts with a renewable Core reference scoped to the one opening job.
pub async fn serve(app: App) {
    tokio::join!(external::release_due(&app), scheduler(&app));
}

async fn scheduler(app: &App) {
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        while tasks.try_join_next().is_some() {}
        let users = app.credentials.lock().await.clone();
        for (user, token) in users {
            // Only the head can run. A queued sibling must not defeat its
            // retry deadline or cause a Core revalidation on every tick.
            let Ok(mut rows)=sqlx::query_scalar::<_,String>("SELECT c.id FROM chats c JOIN jobs j ON j.seq=(
              SELECT MIN(seq) FROM jobs WHERE chat=c.id AND state IN ('starting','running','stopping','queued'))
              WHERE c.owner=? AND (j.state IN ('starting','running','stopping') OR (j.state='queued' AND
                  (c.paused=0 OR EXISTS(SELECT 1 FROM live_inputs WHERE job=j.id))))
              AND j.retry_at<=unixepoch() AND (NOT EXISTS(SELECT 1 FROM external_launch_grants g WHERE g.job=j.id AND g.revoked=0)
                   OR EXISTS(SELECT 1 FROM live_inputs l JOIN jobs q ON l.job=q.id WHERE q.chat=c.id AND q.state='queued' AND q.retry_at<=unixepoch())) ORDER BY j.seq")
                .bind(&user).fetch_all(&app.db).await else {continue};
            rows.retain(|chat| !app.feeds.busy(chat));
            if rows.is_empty() {
                continue;
            }
            let actor = match auth::verify(app, &token).await {
                Ok((actor, _)) if actor.user == user => actor,
                Err(Problem(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN, _)) => {
                    let mut tokens = app.credentials.lock().await;
                    if tokens.get(&user) == Some(&token) {
                        tokens.remove(&user);
                    }
                    continue;
                }
                _ => continue,
            };
            for chat in rows {
                schedule(app.clone(), &user, Some(actor.clone()), &chat, &mut tasks).await;
            }
        }
        // Scoped authority can start one specific chat even when its owner
        // does not have a browser open. Never use it to pick up adjacent jobs.
        if let Ok(pending) = external::pending(app).await {
            for (chat, owner) in pending {
                if !app.feeds.busy(&chat) {
                    schedule(app.clone(), &owner, None, &chat, &mut tasks).await;
                }
            }
        }
        let _ = external::expire_unsent(app).await;
        tokio::select! { _=tokio::time::sleep(Duration::from_millis(1100))=>{}, _=app.wake.notified()=>{} }
    }
}

async fn schedule(
    app: App,
    owner: &str,
    actor: Option<Actor>,
    chat: &str,
    tasks: &mut tokio::task::JoinSet<()>,
) {
    // Register before claim so a concurrent stop/check cannot be lost.
    let lease = app.feeds.reserve(chat, actor.as_ref());
    let Ok(Some(row)) = claim(&app, owner, chat, actor.is_none(), None).await else {
        return;
    };
    let user = owner.to_owned();
    tasks.spawn(async move {
        let job: String = row.get("id");
        let scoped = actor.is_none();
        let actor = match actor {
            Some(actor) => actor,
            None => {
                let status = row.get::<&str, _>("state");
                if status == "stopping" && row.get::<Option<&str>, _>("command").is_none() {
                    let _ = finish_stopped(&app, &job).await;
                    return;
                }
                let reference = row.get::<&str, _>("launch_ref");
                match external::token(&app, &job, reference, status == "queued").await {
                    Ok(token) => Actor { user, token },
                    Err(problem) => {
                        if problem.0 == StatusCode::FORBIDDEN {
                            return; // revoke() has already resolved this claim.
                        }
                        if status == "queued" {
                            // No submission was attempted. Give the slot back
                            // while Core is unavailable, even after provider_busy.
                            let _ = sqlx::query("UPDATE jobs SET state='queued',retry_at=unixepoch()+5,reason=? WHERE id=? AND state='starting'")
                                .bind("Нет связи с Core. Повторяем проверку доступа.").bind(&job)
                                .execute(&app.db).await;
                        } else {
                            let _ = defer(&app, &job, problem).await;
                        }
                        return;
                    }
                }
            }
        };
        let result = advance(&app, &actor, &row, scoped, &[]).await;
        drop(row);
        let result = match result {
            Ok(Some(point)) => {
                let result = lease.wait(&app, &actor, &job, point, scoped).await;
                if result.is_ok() {
                    drop(lease);
                    app.wake.notify_one();
                }
                result
            }
            Ok(None) => return,
            Err(problem) => Err(problem),
        };
        if let Err(problem) = result {
            if scoped && matches!(problem.0, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED) {
                external::invalidate(&app, &job).await;
            }
            let _ = defer(&app, &job, problem).await;
        }
    });
}

// A stream may span many observations. Recheck the same authority and
// current queue head before each read, just as on a fresh scheduler pass.
pub(super) async fn refresh(
    app: &App,
    actor: &Actor,
    chat: &str,
    job: &str,
    scoped: bool,
    provider: &Value,
    buffered: &[Arc<Value>],
) -> Result<Option<recovery::Checkpoint>> {
    if !scoped {
        if app.credentials.lock().await.get(&actor.user) != Some(&actor.token) {
            return Ok(None);
        }
        if !matches!(auth::verify(app, &actor.token).await, Ok((a, _)) if a.user == actor.user) {
            return Ok(None);
        }
    }
    let Some(row) = claim(app, &actor.user, chat, scoped, Some(job)).await? else {
        return Ok(None);
    };
    if saved(&row, "binding")?["provider"] != *provider {
        return Ok(None);
    }
    if scoped {
        match external::token(app, job, row.get("launch_ref"), false).await {
            Ok(token) if token == actor.token => {}
            Ok(_) | Err(Problem(StatusCode::FORBIDDEN, _)) => return Ok(None),
            Err(problem) => return Err(problem),
        }
    }
    advance(app, actor, &row, scoped, buffered).await
}

async fn claim(
    app: &App,
    owner: &str,
    chat: &str,
    scoped: bool,
    following: Option<&str>,
) -> Result<Option<SqliteRow>> {
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    let Some(row)=sqlx::query("SELECT j.*,c.paused, g.launch_ref, EXISTS(SELECT 1 FROM external_launches l WHERE l.job=j.id AND l.owner=c.owner) AS external_start,c.selection AS current_selection,c.session_id AS current_session,
        c.binding AS current_binding, r.source,r.request,r.response,r.control,r.reserved,
        x.job IS NOT NULL AS external_resume, root.command->>'configurationRevision' AS resume_configuration,
        root.session_body AS original_body,
        r.generation,r.decision,r.revision AS decision_rev,
        json_extract(original.snapshot,'$.configurationRevision') AS configuration,
        json_extract(original.command,'$.resources') AS original_resources,
        retry.job IS NOT NULL AS retrying,previous.command->>'resources' AS retry_resources,
        l.source AS live_source,l.generation AS live_generation,l.revision AS live_revision,
        json_extract(src.binding,'$.provider') AS live_provider
        FROM jobs j JOIN chats c ON c.id=j.chat
        LEFT JOIN external_launch_grants g ON g.job=j.id AND g.revoked=0
        LEFT JOIN external_continuations x ON x.job=j.id
        LEFT JOIN jobs root ON root.id=j.chat AND x.job IS NOT NULL
        LEFT JOIN decision_replies r ON r.job=j.id LEFT JOIN jobs original ON original.id=r.source
        LEFT JOIN message_retries retry ON retry.job=j.id LEFT JOIN jobs previous ON previous.id=retry.source
        LEFT JOIN live_inputs l ON l.job=j.id LEFT JOIN jobs src ON src.id=l.source
        WHERE j.chat=? AND c.owner=? AND (?=0 OR g.job IS NOT NULL) AND j.state IN ('queued','starting','running','stopping')
        AND (j.state!='queued' OR l.job IS NOT NULL OR x.job IS NOT NULL OR NOT EXISTS(SELECT 1 FROM areas w JOIN area_chats m ON w.id=m.area
              WHERE m.chat=c.id AND (w.deletion IS NOT NULL OR w.preparing IS NOT NULL OR w.completed=1)))
        ORDER BY CASE WHEN j.state='stopping' THEN 0
          WHEN l.job IS NOT NULL AND j.retry_at<=unixepoch() THEN 1 ELSE 2 END,j.seq LIMIT 1")
        .bind(chat).bind(owner).bind(scoped).fetch_optional(&mut *tx).await? else{return Ok(None)};
    let opening = row.get::<bool, _>("external_start");
    let status = row.get::<&str, _>("state");
    if let Some(job) = following
        && (status != "running" || row.get::<&str, _>("id") != job)
    {
        return Ok(None);
    }
    if scoped != row.get::<Option<&str>, _>("launch_ref").is_some() {
        return Ok(None);
    }
    if scoped {
        if !opening || (row.get::<&str, _>("id") != chat && !row.get::<bool, _>("external_resume"))
        {
            return Ok(None);
        }
    } else if opening && matches!(status, "queued" | "starting") {
        // A browser grant must never launch a queued external request, even
        // after a restart. Only observe an ambiguous submission by its run ID.
        if status == "queued" || row.get::<Option<&str>, _>("command").is_none() {
            return Ok(None);
        }
    }
    if row.get::<i64, _>("retry_at") > time::OffsetDateTime::now_utc().unix_timestamp() {
        return Ok(None);
    }
    if row.get::<&str, _>("state") == "queued"
        && row.get::<Option<&str>, _>("live_source").is_none()
    {
        if row.get::<bool, _>("paused") {
            return Ok(None);
        }
        let full:bool=sqlx::query_scalar("SELECT COUNT(*)>=COALESCE((SELECT max_runs FROM settings WHERE owner=?),4)
          FROM jobs j JOIN chats c ON c.id=j.chat WHERE c.owner=? AND j.state IN ('starting','running','stopping')")
          .bind(owner).bind(owner).fetch_one(&mut *tx).await?;
        let job = row.get::<&str, _>("id");
        if full {
            sqlx::query("UPDATE jobs SET reason='Достигнут лимит одновременных запусков',retry_at=unixepoch()+2 WHERE id=?")
                .bind(job).execute(&mut *tx).await?;
            tx.commit().await?;
            return Ok(None);
        }
        sqlx::query("UPDATE jobs SET state='starting' WHERE id=?")
            .bind(job)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Some(row))
}

fn saved(row: &SqliteRow, column: &str) -> Result<Value> {
    row.get::<Option<&str>, _>(column)
        .map(read_json)
        .unwrap_or(Ok(Value::Null))
}
async fn advance(
    app: &App,
    actor: &Actor,
    row: &SqliteRow,
    scoped: bool,
    buffered: &[Arc<Value>],
) -> Result<Option<recovery::Checkpoint>> {
    let job = row.get::<&str, _>("id");
    let chat = row.get::<&str, _>("chat");
    let status = row.get::<&str, _>("state");
    if row.get::<Option<&str>, _>("live_source").is_some() {
        return steering::deliver(app, actor, row).await.map(|()| None);
    }
    let selection = saved(row, "selection")?;
    let transfer = row.get::<&str, _>("context").strip_prefix("fresh:");
    let mut binding = saved(row, "binding")?;
    let mut sid = row
        .get::<Option<String>, _>("session_id")
        .unwrap_or_default();
    let mut body = saved(row, "session_body")?;
    let mut command = saved(row, "command")?;
    let reply = decisions::is_reply(row);
    let retrying = row.get::<bool, _>("retrying");
    if status == "stopping" && command.is_null() && row.get::<Option<&str>, _>("control").is_none()
    {
        return finish_stopped(app, job).await.map(|()| None);
    }
    // Reconcile any uncertain POST first. If access has since been revoked
    // we still need its reserved run ID to release the slot without starting.
    let recovering_reply =
        reply && !row.get::<bool, _>("reserved") && row.get::<Option<&str>, _>("control").is_some();
    if matches!(status, "queued" | "starting") && command.is_null() && !recovering_reply {
        delegation::check_assignment(&app.db, job).await?;
    }
    let resume = row.get::<bool, _>("external_resume");
    if resume && (binding.is_null() || sid != chat || !body.is_null()) {
        return Err(conflict("Исходная сессия MCP недоступна"));
    }
    if binding.is_null() {
        let skills = tools::profile_skills(app, actor, &selection).await?;
        let current = saved(row, "current_binding")?;
        let same_skills = tools::same_skills(&current, &skills);
        // A resumed prompt may rely entirely on native history. Never move a
        // retry into a new session unless the user requested a fresh one.
        if retrying && transfer.is_none() && !same_skills {
            return Err(conflict(
                "Навыки профиля изменились. Проверьте профиль и отправьте сообщение заново.",
            ));
        }
        let reuse = transfer.is_none()
            && selection == saved(row, "current_selection")?
            && same_skills
            && !current.is_null();
        if reuse {
            binding = current;
            sid = row.get("current_session");
        } else {
            binding = providers::resolve(app, actor, &selection).await?;
            sid = if row.get::<bool, _>("external_start") {
                job.into()
            } else {
                id()
            };
            body = json!({"configuration":{"connection":binding["connection"]}});
            tools::platform::configure(&app.bridge, &mut body, &mut binding, skills).await?;
        }
        let result = sqlx::query(
            "UPDATE jobs SET binding=?,session_id=?,session_body=? WHERE id=? AND state='starting'",
        )
        .bind(binding.to_string())
        .bind(&sid)
        .bind(body.to_string())
        .bind(job)
        .execute(&app.db)
        .await?;
        if result.rows_affected() == 0 {
            return Ok(None);
        }
    }
    let agent = app.core.agent(&actor.token, &binding["provider"])?;
    if reply && !row.get::<bool, _>("reserved") {
        // Check for profile or worktree changes before reserving a provider
        // slot. Once a response may have arrived, recover its receipt first.
        if row.get::<Option<&str>, _>("control").is_none() {
            let skills = tools::profile_skills(app, actor, &selection).await?;
            if !tools::same_skills(&binding, &skills) {
                return Err(conflict("Навыки профиля изменились. Ответ не передан."));
            }
            build_context(app, actor, chat, &selection, "none").await?;
            decisions::prepare_area(app, actor, row, &mut json!({})).await?;
        }
        return decisions::reserve(app, &agent, row).await.map(|()| None);
    }
    // A previous process may have crashed after persisting the command but before
    // recording admission. Reconcile this exact UUID before replaying the PUT.
    let uncertain = status == "starting" && !command.is_null();
    if uncertain {
        match agent.run(job).await {
            // A reservation already has a snapshot, even before the PUT.
            Ok(s)
                if reply
                    && s["ref"]["id"] == job
                    && s["sessionId"] == sid
                    && s["state"] == "queued"
                    && s["stopConfirmed"] == true => {}
            Ok(mut snapshot) if snapshot["sessionId"] == sid && snapshot["ref"]["id"] == job => {
                recovery::restore(&agent, job, &saved(row, "snapshot")?, &mut snapshot).await?;
                return save(app, job, chat, &sid, &binding, &selection, &snapshot).await;
            }
            Err(error) if error.status() == Some(404) => {
                if row.get::<bool, _>("external_start") && !scoped {
                    return fence_start(app, job).await.map(|()| None);
                }
            }
            _ => return Err(unconfirmed()),
        }
    }
    if status == "stopping" {
        let mut stop = saved(row, "stop_body")?;
        if stop.is_null() {
            stop = json!({"requestId":row.get::<&str, _>("stop_id")});
            if !reply && row.get::<Option<String>, _>("snapshot").is_none() {
                stop["fenceIfNotAdmitted"] =
                    json!({"sessionId":sid,"startDigest":providers::fingerprint(&command)});
            }
            sqlx::query("UPDATE jobs SET stop_body=? WHERE id=? AND state='stopping'")
                .bind(stop.to_string())
                .bind(job)
                .execute(&app.db)
                .await?;
        }
        if let Err(failure) = agent.cancel(job, &stop).await {
            // A stop receipt may be lost even after the provider finished.
            // Only a matching terminal observation below can release its slot.
            if !matches!(failure.status(), Some(404 | 409 | 410 | 422)) {
                return Err(failure.into());
            }
        }
    }
    let external = row.get::<bool, _>("external_start");
    let observe_only = external && !scoped;
    let active = matches!(status, "running" | "stopping");
    let mut snapshot = if active || observe_only {
        match agent.run(job).await {
            Err(error) if active && error.status() == Some(403) => {
                return Err(Problem(
                    StatusCode::FORBIDDEN,
                    "Нет доступа к состоянию запуска. Проверьте права Harness на доступ к провайдеру. Остановка не подтверждена.",
                ));
            }
            result => result?,
        }
    } else {
        if command.is_null() {
            let session = if !body.is_null() {
                agent.create_session(&sid, &body).await?
            } else {
                agent.session(&sid).await?
            };
            if resume {
                let target = providers::qualified(
                    &session["ref"]["provider"],
                    &session["configuration"]["connection"],
                );
                if session["nativeState"] != "available"
                    || !session["activeRun"].is_null()
                    || providers::fingerprint(&target) != selection["connectionId"]
                    || session["configurationRevision"].as_str()
                        != row.get::<Option<&str>, _>("resume_configuration")
                    || session["configuration"] != saved(row, "original_body")?["configuration"]
                {
                    return Err(conflict(
                        "Конфигурация или состояние исходной сессии MCP изменились",
                    ));
                }
            }
            if reply {
                decisions::check_session(row, &session)?;
                let skills = tools::profile_skills(app, actor, &selection).await?;
                if !tools::same_skills(&binding, &skills) {
                    return Err(conflict("Навыки профиля изменились. Ответ не передан."));
                }
            }
            let capabilities = agent.capabilities().await?;
            let continuation = match session["nativeState"].as_str() {
                Some("not_created") => "start",
                Some("available") => {
                    if !capabilities["capabilities"]
                        .as_array()
                        .is_some_and(|c| c.iter().any(|v| v == "session.resume"))
                    {
                        return Err(conflict(
                            "Провайдер не поддерживает продолжение этой сессии",
                        ));
                    }
                    "resume"
                }
                _ => return Err(conflict("Нативная сессия недоступна")),
            };
            if session["ref"]["id"] != sid
                || !session["revision"].is_string()
                || !session["configurationRevision"].is_string()
            {
                return Err(providers::unavailable());
            }
            command = json!({"expectedSessionRevision":session["revision"],"configurationRevision":session["configurationRevision"],
                "continuation":continuation,"input":decisions::input(row),
                "selection":{"model":selection["model"],"reasoningEffort":selection["effort"]}});
            let mode = if let Some(mode) = transfer {
                mode
            } else if retrying {
                row.get("context")
            } else if selection == saved(row, "current_selection")? {
                let previous = saved(row, "current_binding")?;
                if !previous.is_null() && previous["skillIds"] != binding["skillIds"] {
                    "last"
                } else {
                    "none"
                }
            } else {
                row.get("context")
            };
            let mut context = build_context(app, actor, chat, &selection, mode).await?;
            // Native configurations are immutable. Upgrade the context of old sessions
            // without rotating their IDs or rewriting an already submitted command.
            if binding["platformSkillId"].is_null() {
                tools::platform::legacy_context(&app.bridge, &session, &mut context).await?;
            }
            if !context.is_empty() {
                command["context"] = Value::Array(context)
            }
            if !reply && !external {
                inputs::prepare(app, actor, job, &binding["provider"], &mut command).await?;
            }
            // External Core authority excludes extra MCP targets, worktree
            // resources and recursive workflow grants.
            let mcp_digest = if external {
                None
            } else {
                let digest = tools::attach_mcp(app, actor, &capabilities, &mut command).await?;
                if reply {
                    decisions::prepare_area(app, actor, row, &mut command).await?;
                } else {
                    areas::prepare(app, actor, chat, &mut command).await?;
                    if retrying {
                        // Never redirect a retry to a different worktree. Current
                        // revisions and grants still come from the normal preparation.
                        decisions::check_resources(&saved(row, "retry_resources")?, &mut command)?;
                    }
                }
                delegation::prepare(app, actor, chat, job, &capabilities, &mut command).await?;
                digest
            };
            let mut tx = app.db.begin().await?;
            // A retry must reproduce the transfer we actually used. Resuming
            // an unchanged session ignores any requested history transfer.
            let effective_context = if transfer.is_some() {
                row.get::<&str, _>("context")
            } else {
                mode
            };
            if sqlx::query("UPDATE jobs SET command=?,context=? WHERE id=? AND state='starting'")
                .bind(command.to_string())
                .bind(effective_context)
                .bind(job)
                .execute(&mut *tx)
                .await?
                .rows_affected()
                == 0
            {
                return Ok(None);
            }
            if let Some(digest) = mcp_digest {
                sqlx::query("INSERT INTO mcp_admissions(job,digest) VALUES(?,?)")
                    .bind(job)
                    .bind(digest)
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
        } else if !tools::replay_allowed(app, actor, job, &command)
            .await
            .map_err(|_| unconfirmed())?
        {
            if uncertain {
                return fence_start(app, job).await.map(|()| None);
            }
            return Err(conflict(
                "Доступ к инструментам изменился до запуска. Отправьте сообщение ещё раз.",
            ));
        }
        match delegation::start_run(app, actor, &binding, &agent, &sid, job, &command).await {
            Ok(data) => data,
            Err(e) if uncertain && e.code() == "assignment_revoked" => {
                return fence_start(app, job).await.map(|()| None);
            }
            Err(e)
                if e.status() == Some(409)
                    && matches!(e.code(), "provider_busy" | "session_busy") =>
            {
                let reason = if e.code() == "provider_busy" {
                    "Все слоты провайдера заняты"
                } else {
                    "Провайдер завершает предыдущий запуск"
                };
                // A reserved continuation must keep its place and cancellation
                // must reach the provider, even before native admission.
                sqlx::query("UPDATE jobs SET state=?,retry_at=unixepoch()+4,reason=? WHERE id=? AND state='starting'")
                    .bind(if reply {"starting"} else {"queued"}).bind(reason).bind(job).execute(&app.db).await?;
                return Ok(None);
            }
            Err(_) if uncertain => return Err(unconfirmed()),
            Err(e) => return Err(e.into()),
        }
    };
    if snapshot["ref"]["id"] != job || snapshot["sessionId"] != sid {
        return Err(providers::unavailable());
    }
    recovery::restore_from(
        &agent,
        job,
        &saved(row, "snapshot")?,
        &mut snapshot,
        buffered,
    )
    .await?;
    save(app, job, chat, &sid, &binding, &selection, &snapshot).await
}

// A 404 cannot rule out an earlier PUT still in flight. Never resubmit after
// revocation. Fence that exact command and retain the slot until confirmation.
async fn fence_start(app: &App, job: &str) -> Result<()> {
    sqlx::query(
        "UPDATE jobs SET state='stopping',stop_id=?,retry_at=0 WHERE id=? AND state='starting'",
    )
    .bind(id())
    .bind(job)
    .execute(&app.db)
    .await?;
    Ok(())
}

fn unconfirmed() -> Problem {
    Problem(
        StatusCode::SERVICE_UNAVAILABLE,
        "Не удалось подтвердить состояние запуска. Повторяем проверку.",
    )
}
async fn build_context(
    app: &App,
    actor: &Actor,
    chat: &str,
    selection: &Value,
    mode: &str,
) -> Result<Vec<Value>> {
    let mut blocks = vec![];
    let (_, instructions) = api::user_settings(app, &actor.user).await?;
    if !instructions.trim().is_empty() {
        blocks.push(json!({"id":"general","text":instructions}));
    }
    if let Some(profile) = selection["profileId"].as_str() {
        let raw =
            sqlx::query_scalar::<_, String>("SELECT data FROM profiles WHERE owner=? AND id=?")
                .bind(&actor.user)
                .bind(profile)
                .fetch_optional(&app.db)
                .await?
                .ok_or_else(|| conflict("Профиль удалён. Выберите исполнителя."))?;
        let p = read_json(&raw)?;
        if ["connectionId", "model", "effort"]
            .iter()
            .any(|key| p[*key] != selection[*key])
        {
            return Err(conflict(
                "Исполнитель профиля изменился. Выберите его заново.",
            ));
        }
        if let Some(instructions) = p["instructions"].as_str().filter(|s| !s.trim().is_empty()) {
            blocks.push(json!({"id":"profile","text":instructions}));
        }
    }
    if mode != "none" {
        let mut history = vec![];
        let mut size = 0;
        let mut updates = Vec::new();
        let mut update_bytes = 0;
        let too_large =
            || conflict("История слишком велика для переноса. Выберите последнее сообщение.");
        let mut rows = sqlx::query(
            "SELECT j.id,j.text,j.snapshot,l.source,l.anchor FROM jobs j
             LEFT JOIN live_inputs l ON l.job=j.id
             WHERE j.chat=? AND j.state='succeeded'
             AND (l.job IS NULL OR EXISTS(SELECT 1 FROM jobs r WHERE r.id=l.source AND r.state='succeeded'))
             ORDER BY j.seq DESC",
        )
        .bind(chat)
        .fetch(&app.db);
        use futures_util::TryStreamExt;
        while let Some(row) = rows.try_next().await? {
            let snapshot = saved(&row, "snapshot")?;
            let text = row.get::<&str, _>("text");
            if let Some(source) = row.get::<Option<String>, _>("source") {
                if mode != "last" {
                    update_bytes += text.len();
                    if size + update_bytes > 240_000 {
                        return Err(too_large());
                    }
                    updates.push((
                        source,
                        row.get::<String, _>("anchor"),
                        json!({"role":"user","text":text}),
                    ));
                }
                continue;
            }
            let block = if mode == "last" {
                api::answer(&snapshot)
            } else if !updates.is_empty() {
                let id = row.get::<&str, _>("id");
                let mut messages = vec![json!({"role":"user","id":id,"text":text})];
                api::transcript(&mut messages, id, &snapshot);
                updates.reverse();
                steering::interleave(&mut messages, std::mem::take(&mut updates));
                update_bytes = 0;
                messages
                    .iter()
                    .filter_map(|m| {
                        let label = match m["role"].as_str()? {
                            "user" => "Пользователь",
                            "assistant" => "Ассистент",
                            _ => return None,
                        };
                        Some(format!("{label}: {}", m["text"].as_str()?))
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n")
            } else {
                format!(
                    "Пользователь: {}\nАссистент: {}",
                    row.get::<&str, _>("text"),
                    answer::all(&snapshot)
                )
            };
            size += block.len() + 2;
            if size > 240_000 {
                return Err(too_large());
            }
            if !block.trim().is_empty() {
                history.push(block)
            }
            if mode == "last" {
                break;
            }
        }
        history.reverse();
        if !history.is_empty() {
            blocks.push(json!({"id":"conversation","text":history.join("\n\n")}))
        }
    }
    Ok(blocks)
}
async fn save(
    app: &App,
    job: &str,
    chat: &str,
    sid: &str,
    binding: &Value,
    selection: &Value,
    snapshot: &Value,
) -> Result<Option<recovery::Checkpoint>> {
    let measured = diagnostics::tokenize::prepare(&app.db, job, selection, snapshot).await?;
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    let current = sqlx::query_scalar::<_, String>("SELECT state FROM jobs WHERE id=?")
        .bind(job)
        .fetch_one(&mut *tx)
        .await?;
    let state = match snapshot["state"].as_str() {
        Some("waiting_for_input")
            if snapshot["phase"] == "parked"
                && snapshot["stopConfirmed"] == true
                && !recovery::uncertain(snapshot)
                && snapshot["pending"].as_array().is_some_and(|p| {
                    !p.is_empty() && p.iter().all(|d| d["delivery"] == "next_turn")
                }) =>
        {
            "succeeded"
        }
        Some(s @ ("succeeded" | "cancelled" | "failed"))
            if snapshot["stopConfirmed"] == true && !recovery::uncertain(snapshot) =>
        {
            s
        }
        _ if current == "stopping" => "stopping",
        _ => "running",
    };
    // Count inbox cards, including one recovery action instead of stale
    // questions when the provider cannot confirm the run.
    let pending = if state == "succeeded" {
        snapshot["pending"].as_array().map_or(0, |p| {
            p.iter().filter(|d| d["delivery"] == "next_turn").count()
        }) as i64
    } else if state != "running" {
        0
    } else if recovery::uncertain(snapshot) {
        1
    } else {
        snapshot["pending"]
            .as_array()
            .map_or(0, |items| items.iter().filter(|d| d.is_object()).count()) as i64
    };
    let mut compact = snapshot.clone();
    // Persist transfer work in the same commit as the observed run, including
    // a final snapshot that won't be polled again. Never replay a generation.
    let ids = outputs::observe(&mut tx, job, snapshot, state).await?;
    if let Some(fields) = compact.as_object_mut() {
        // Even an output-only checkpoint can precede a later message. Keep
        // the IDs for incremental ordering, never the transfer metadata.
        if ids.is_empty() {
            fields.remove("outputs");
        } else {
            fields.insert("outputs".into(), Value::Array(ids));
        }
    }
    if let Some(tools) = compact["tools"].as_array_mut() {
        for tool in tools {
            *tool = tool_history::compact(tool);
        }
    }
    let data = compact.to_string();
    let changed=sqlx::query("UPDATE jobs SET snapshot=?,state=?,retry_at=0,pending=? WHERE id=? AND (snapshot IS NOT ? OR state!=? OR pending!=? OR retry_at>0)")
        .bind(&data).bind(state).bind(pending).bind(job).bind(&data).bind(state).bind(pending).execute(&mut *tx).await?;
    if !recovery::uncertain(snapshot) {
        external::record_observation(&mut tx, job, changed.rows_affected() > 0).await?;
    }
    let mut refresh_sources = false;
    if changed.rows_affected() > 0 {
        if state == "running" {
            steering::reconsider(&mut tx, job, snapshot).await?;
        }
        diagnostics::observe(&mut tx, job, snapshot).await?;
        if let Some(counts) = measured {
            counts.save(&mut tx, job).await?;
        }
        refresh_sources = areas::discovery::observe(&mut tx, job, snapshot, state).await?;
        let problem = (state == "failed").then(|| api::retry::problem(snapshot));
        sqlx::query("UPDATE chats SET updated=?,session_id=?,binding=?,selection=?,problem=?,paused=CASE WHEN ? THEN 1 ELSE paused END WHERE id=?")
            .bind(now()).bind(sid).bind(binding.to_string()).bind(selection.to_string()).bind(problem)
            .bind(matches!(state,"failed"|"cancelled")).bind(chat).execute(&mut *tx).await?;
    }
    // A provider can remain silent while a control receipt needs retry.
    // Keep observing the run until the delivery outcome has been resolved.
    let checking = state == "running"
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM jobs j JOIN live_inputs l ON l.job=j.id
        WHERE j.chat=? AND j.state='queued')",
        )
        .bind(chat)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    if refresh_sources {
        app.views.invalidate().await;
    }
    Ok(if checking {
        None
    } else {
        recovery::Checkpoint::new(state, binding, snapshot)
    })
}
async fn finish_stopped(app: &App, job: &str) -> Result<()> {
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    // Nothing reached the provider. Restore the original question just
    // like cancelling an item that is still in the queue.
    sqlx::query("DELETE FROM decision_replies WHERE job=? AND control IS NULL")
        .bind(job)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE jobs SET state='cancelled' WHERE id=? AND state='stopping'")
        .bind(job)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}
async fn defer(app: &App, job: &str, problem: Problem) -> Result<()> {
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    let (status, unsent) =
        sqlx::query_as::<_, (String, bool)>("SELECT state,command IS NULL FROM jobs WHERE id=?")
            .bind(job)
            .fetch_one(&mut *tx)
            .await?;
    if status == "queued" {
        // A pending control has a dedicated delivery status. Do not mask
        // the source run's own error or mark the whole chat as interrupted.
        sqlx::query("UPDATE jobs SET retry_at=unixepoch()+5 WHERE id=?")
            .bind(job)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(());
    }
    // Unknown delivery must retain the exact run identity and its slot. Only
    // an explicit admission refusal before the first snapshot is conclusive.
    let refused = matches!(problem.0.as_u16(), 400 | 404 | 409 | 413 | 422);
    if status == "stopping"
        && refused
        && unsent
        && sqlx::query("DELETE FROM decision_replies WHERE job=? AND reserved=0")
            .bind(job)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 1
    {
        sqlx::query("UPDATE jobs SET state='cancelled' WHERE id=?")
            .bind(job)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(());
    }
    let rejected =
        status == "starting" && (refused || (unsent && problem.0 == StatusCode::FORBIDDEN));
    if rejected {
        let reserved: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM decision_replies WHERE job=? AND reserved=1)",
        )
        .bind(job)
        .fetch_one(&mut *tx)
        .await?;
        if reserved {
            // A reservation occupies a native slot even if validation failed
            // before PUT. Fence it using the provider-assigned identity.
            sqlx::query("UPDATE jobs SET state='stopping',stop_id=?,retry_at=0 WHERE id=?")
                .bind(id())
                .bind(job)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query("DELETE FROM decision_replies WHERE job=?")
                .bind(job)
                .execute(&mut *tx)
                .await?;
            sqlx::query("UPDATE jobs SET state='failed' WHERE id=?")
                .bind(job)
                .execute(&mut *tx)
                .await?;
        }
    } else {
        sqlx::query("UPDATE jobs SET retry_at=unixepoch()+5 WHERE id=?")
            .bind(job)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE chats SET problem=?,paused=CASE WHEN ? THEN 1 ELSE paused END,updated=? WHERE id=(SELECT chat FROM jobs WHERE id=?)")
        .bind(problem.1).bind(rejected).bind(now()).bind(job).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}
