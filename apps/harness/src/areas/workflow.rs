use super::*;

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
