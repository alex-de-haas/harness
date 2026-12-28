use super::*;

// Other clients can complete or resume a workspace without a Harness PATCH.
// Read the local versions first, then one fresh inventory for this grant. A
// cached inventory could predate a newer local Complete or Resume.
pub(crate) async fn reconcile(app: &App, actor: &Actor) -> Result<bool> {
    let linked = sqlx::query_as::<_, (String, String, bool, String)>(
        "SELECT id,core_id,completed,updated FROM areas WHERE owner=? AND core_id IS NOT NULL
         AND preparing IS NULL AND deletion IS NULL",
    )
    .bind(&actor.user)
    .fetch_all(&app.db)
    .await?;
    if linked.is_empty() {
        return Ok(false);
    }
    let view = app
        .bridge
        .call(&actor.token, Method::GET, "/workspace-inspection", None)
        .await?;
    let states: HashMap<_, _> = view["workspaces"]
        .as_array()
        .ok_or_else(bad)?
        .iter()
        .filter_map(|ws| {
            let id = ws["id"].as_str()?;
            let workflow = &ws["workflow"];
            let revision = workflow["revision"].as_i64()?;
            let done = match workflow["state"].as_str()? {
                "completed" => true,
                "in-progress" if workflow["closure"].is_null() => false,
                _ => return None,
            };
            Some((id, (done, revision)))
        })
        .collect();
    let mut modified = false;
    for (area, core, completed, updated) in linked {
        let Some(&(done, revision)) = states.get(core.as_str()) else {
            continue;
        };
        if completed == done {
            continue;
        }
        let _guard = app.views.writer(&area).await;
        let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
        if done && let Err(error) = operations::ensure_quiet(&mut tx, &area, true).await {
            if error.0 == StatusCode::CONFLICT {
                continue;
            }
            return Err(error);
        }
        // Never overwrite an intervening local edit or release a pending
        // request until Core confirms its target at a newer revision.
        let changed = sqlx::query(
            "UPDATE areas SET completed=?,updated=? WHERE id=? AND owner=? AND core_id=?
             AND updated=? AND completed=? AND preparing IS NULL AND deletion IS NULL
             AND NOT EXISTS(SELECT 1 FROM area_workflows WHERE area=areas.id
                            AND (action<>? OR revision>=?))",
        )
        .bind(done)
        .bind(now())
        .bind(&area)
        .bind(&actor.user)
        .bind(core)
        .bind(updated)
        .bind(completed)
        .bind(if done { "complete" } else { "resume" })
        .bind(revision)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() == 1 {
            modified = true;
            sqlx::query("DELETE FROM area_workflows WHERE area=?")
                .bind(&area)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
    }
    Ok(modified)
}

// Hold the per-area writer across the call, never a SQLite transaction. The saved
// revision fences new submissions and lets retries recover a lost Core response.
pub(super) async fn change(
    app: &App,
    actor: &Actor,
    area: &str,
    core: &str,
    done: bool,
) -> Result<()> {
    let path = format!("/workspace-inspection/{core}/workflow");
    let (action, target) = if done {
        ("complete", "completed")
    } else {
        ("resume", "in-progress")
    };
    let current = app
        .bridge
        .call(&actor.token, Method::GET, &path, None)
        .await?;
    if current["state"] == target && (done || current["closure"].is_null()) {
        return Ok(());
    }
    let revision = current["revision"].as_i64().ok_or_else(bad)?;
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    if done {
        operations::ensure_quiet(&mut tx, area, true).await?;
    }
    let (request, expected, saved) = sqlx::query_as::<_, (String, i64, String)>(
        "INSERT INTO area_workflows(area,request,revision,action) VALUES(?,?,?,?)
         ON CONFLICT(area) DO UPDATE SET area=excluded.area RETURNING request,revision,action",
    )
    .bind(area)
    .bind(id())
    .bind(revision)
    .bind(action)
    .fetch_one(&mut *tx)
    .await?;
    if saved != action {
        return Err(conflict("Повторите начатое изменение статуса области"));
    }
    tx.commit().await?;
    let result = app
        .bridge
        .call(
            &actor.token,
            Method::POST,
            &format!("{path}/{action}"),
            Some(&json!({"requestId":request,"expectedRevision":expected})),
        )
        .await;
    match result {
        Ok(state) if state["state"] == target => Ok(()),
        Ok(_) => Err(conflict("Core не подтвердил изменение статуса области")),
        Err(error) => {
            if error.0.is_client_error() {
                sqlx::query("DELETE FROM area_workflows WHERE area=? AND request=?")
                    .bind(area)
                    .bind(request)
                    .execute(&app.db)
                    .await?;
            }
            Err(error)
        }
    }
}

// Core diagnostics can contain absolute host paths and provider details.
pub(super) fn deletion_reason(receipt: &Value) -> Option<&'static str> {
    match receipt["errorCode"].as_str() {
        Some("workspace_io_failed" | "workspace_access_denied") => Some(
            "Не удалось удалить файлы. Закройте программы, которые их используют, и проверьте права доступа.",
        ),
        Some("workspace_in_use" | "resource_in_use") => {
            Some("Рабочая область ещё используется. Проверьте запущенные приложения и сеансы.")
        }
        Some("workspace_consumer_unavailable") => Some(
            "Core не смог проверить, какие процессы используют рабочую область. Проверьте доступность Docker.",
        ),
        Some("workspace_ownership_invalid") => {
            Some("Core не смог подтвердить принадлежность файлов рабочей области.")
        }
        Some("workspace_cleanup_pending") => {
            Some("Core ожидает остановки сеанса или очистки тестового окружения.")
        }
        _ if receipt["error"].is_string() => {
            Some("Core не смог завершить очистку. Проверьте журнал Core.")
        }
        _ => None,
    }
}
