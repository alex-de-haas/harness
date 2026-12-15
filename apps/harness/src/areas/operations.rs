use super::*;

pub(super) async fn ensure_quiet(
    db: &mut SqliteConnection,
    area: &str,
    queued: bool,
) -> Result<()> {
    let running:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM jobs j JOIN area_chats m ON m.chat=j.chat
        WHERE m.area=? AND (j.state IN ('starting','running','stopping') OR (? AND j.state='queued')))")
        .bind(area).bind(queued).fetch_one(db).await?;
    if running {
        return Err(conflict("Дождитесь остановки агентов и проверьте очередь"));
    }
    Ok(())
}

pub(super) async fn repository(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(area): Param<String>,
    Json(v): Json<Value>,
) -> Reply {
    let _guard = app.views.writer(&area).await;
    let row = owned(&app, &a, &area).await?;
    let target = api::field(&v, "appId", 128)?;
    if row.get::<bool, _>("completed") || row.get::<Option<&str>, _>("deletion").is_some() {
        return Err(conflict("Область закрыта для изменений"));
    }
    let pending = row.get::<Option<&str>, _>("preparing");
    // Reserve the exact request before the first network call. If the
    // response is lost, the next attempt must recover the same allocation.
    let command = if let Some(raw) = pending {
        let saved = read_json(raw)?;
        if saved["appId"] != target {
            return Err(conflict(
                "Сначала повторите незавершённое подключение приложения",
            ));
        }
        saved
    } else {
        let command = json!({"requestId":api::request_id(&v)?,"sessionId":area,"appId":target,"name":row.get::<&str,_>("title")});
        sqlx::query("UPDATE areas SET preparing=? WHERE id=?")
            .bind(command.to_string())
            .bind(&area)
            .execute(&app.db)
            .await?;
        command
    };
    let result = app
        .bridge
        .call(
            &a.token,
            Method::POST,
            &format!("/sessions/{area}/workspaces"),
            Some(&command),
        )
        .await;
    let result = match result {
        Ok(result) => result,
        Err(problem) => {
            if problem.0.is_client_error() && pending.is_none() {
                sqlx::query("UPDATE areas SET preparing=NULL WHERE id=?")
                    .bind(&area)
                    .execute(&app.db)
                    .await?;
            }
            return Err(problem);
        }
    };
    let core_id = result["workspaceId"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| {
            conflict("Core не подтвердил подготовку рабочей области. Повторите подключение.")
        })?;
    if core(&row).is_ok_and(|stored| stored != core_id) {
        return Err(conflict("Изменился идентификатор рабочей области Core"));
    }
    sqlx::query("UPDATE areas SET core_id=?,preparing=NULL,updated=? WHERE id=?")
        .bind(core_id)
        .bind(now())
        .bind(&area)
        .execute(&app.db)
        .await?;
    app.views.invalidate().await;
    if result["preparation"]["complete"] == false {
        return Err(conflict(
            "Не все исходники приложения удалось подключить. Проверьте доступ к репозиториям.",
        ));
    }
    ok()
}

pub(super) fn project_activations(list: &mut Value) {
    if let Some(items) = list.as_array_mut() {
        for value in items {
            if let Some(map) = value.as_object_mut() {
                map.retain(|key, _| {
                    matches!(
                        key.as_str(),
                        "id" | "apps"
                            | "phase"
                            | "returnedApps"
                            | "coreWorktreeId"
                            | "coreReturned"
                            | "coreSupersededBy"
                            | "error"
                    )
                });
            }
        }
    }
}

pub(super) async fn activation(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param((area, kind)): Param<(String, String)>,
    Json(v): Json<Value>,
) -> Reply {
    if !matches!(
        kind.as_str(),
        "plan" | "apply" | "list" | "status" | "return" | "resume"
    ) {
        return Err(bad());
    }
    let _guard = app.views.writer(&area).await;
    let row = owned(&app, &a, &area).await?;
    require_idle(&row)?;
    let core = core(&row)?;
    let mut result = app
        .bridge
        .call(
            &a.token,
            Method::POST,
            &format!("/workspace-inspection/{core}/activation/{kind}"),
            Some(&v),
        )
        .await?;
    match kind.as_str() {
        "list" => project_activations(&mut result),
        "plan" => {}
        _ => {
            app.views.invalidate().await;
            return ok();
        }
    }
    Ok(Json(result))
}

pub(super) async fn install(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(area): Param<String>,
    Json(v): Json<Value>,
) -> Reply {
    let _guard = app.views.writer(&area).await;
    let row = owned(&app, &a, &area).await?;
    require_idle(&row)?;
    let core = core(&row)?;
    let active = trees(&app, &a, &area, core).await?;
    if active.is_empty() || active.len() > 16 {
        return Err(conflict(
            "Для окружения требуется от 1 до 16 активных рабочих копий",
        ));
    }
    let ids: Vec<_> = active.iter().map(|t| &t["id"]).collect();
    let mut command = json!({"requestId":api::request_id(&v)?,"label":api::field(&v,"label",480)?.trim(),
        "worktreeIds":ids,"mode":"current","context":{"workspaceId":core,"sessionId":area}});
    if let Some(project) = active
        .iter()
        .find_map(|tree| tree["core"]["projectPath"].as_str())
    {
        command["mode"] = json!("source");
        command["projectPath"] = json!(project);
    }
    let env = app
        .bridge
        .call(&a.token, Method::POST, "/core-environments", Some(&command))
        .await?;
    app.views.invalidate().await;
    Ok(Json(env))
}

pub(super) async fn environment(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param((area, env, action)): Param<(String, String, String)>,
    Json(v): Json<Value>,
) -> Reply {
    if !matches!(action.as_str(), "start" | "stop" | "finish")
        || env.is_empty()
        || env.len() > 128
        || !env
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return Err(bad());
    }
    let _guard = app.views.writer(&area).await;
    let row = owned(&app, &a, &area).await?;
    require_idle(&row)?;
    let core = core(&row)?;
    let path = format!("/workspace-inspection/{core}/environments/{env}/{action}");
    let command = json!({"requestId":api::request_id(&v)?,"expectedRevision":v["expectedRevision"].as_u64().ok_or_else(bad)?});
    let env = app
        .bridge
        .call(&a.token, Method::POST, &path, Some(&command))
        .await?;
    app.views.invalidate().await;
    Ok(Json(env))
}

pub(super) async fn review(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(area): Param<String>,
) -> Reply {
    let row = owned(&app, &a, &area).await?;
    if let Some(raw) = row.get::<Option<&str>, _>("deletion") {
        let command = read_json(raw)?;
        let targets: Vec<_> = command["returnTargets"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|key| json!({"key":key}))
            .collect();
        return Ok(Json(
            json!({"requestId":command["requestId"],"returnTargets":targets}),
        ));
    }
    require_idle(&row)?;
    let Ok(core) = core(&row) else {
        return Ok(Json(json!({})));
    };
    Ok(Json(
        app.bridge
            .call(
                &a.token,
                Method::GET,
                &format!("/workspace-inspection/{core}/delete/details"),
                None,
            )
            .await?,
    ))
}

pub(super) async fn remove(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(area): Param<String>,
    Json(v): Json<Value>,
) -> Reply {
    if v["confirmed"] != true {
        return Err(bad());
    }
    let _guard = app.views.writer(&area).await;
    let row = owned(&app, &a, &area).await?;
    let request = api::request_id(&v)?;
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    ensure_quiet(&mut tx, &area, false).await?;
    if let Ok(core) = core(&row) {
        let prior = row.get::<Option<&str>, _>("deletion");
        let command = if let Some(raw) = prior {
            let command = read_json(raw)?;
            if command["requestId"] != request {
                return Err(conflict("Продолжите уже начатое удаление"));
            }
            command
        } else {
            require_idle(&row)?;
            let command = json!({"requestId":request,"returnTargets":v["returnTargets"]});
            sqlx::query("UPDATE areas SET deletion=? WHERE id=?")
                .bind(command.to_string())
                .bind(&area)
                .execute(&mut *tx)
                .await?;
            command
        };
        // This fence prevents queued work and new chats from starting between
        // Core admission and local cleanup, including across restarts.
        tx.commit().await?;
        let result = app
            .bridge
            .call(
                &a.token,
                Method::POST,
                &format!("/workspace-inspection/{core}/delete"),
                Some(&command),
            )
            .await;
        app.views.invalidate().await;
        match result {
            Err(problem) => {
                if prior.is_none() && problem.0.is_client_error() {
                    sqlx::query("UPDATE areas SET deletion=NULL WHERE id=?")
                        .bind(&area)
                        .execute(&app.db)
                        .await?;
                }
                return Err(problem);
            }
            Ok(r) if r["state"] != "removed" => {
                return Ok(Json(
                    json!({"ok":false,"state":r["state"],"requestId":request}),
                ));
            }
            _ => {}
        }
        tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    } else {
        require_idle(&row)?
    }
    sqlx::query(
        "DELETE FROM chats WHERE owner=? AND id IN(SELECT chat FROM area_chats WHERE area=?)",
    )
    .bind(&a.user)
    .bind(&area)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM areas WHERE owner=? AND id=?")
        .bind(&a.user)
        .bind(&area)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    ok()
}
