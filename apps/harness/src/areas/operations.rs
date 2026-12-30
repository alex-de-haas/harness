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

fn component(v: &Value) -> Result<&str> {
    let target = match (v.get("target"), v.get("appId")) {
        (None, Some(_)) => v,
        (Some(t), None) if t["kind"] == "app" => t,
        (Some(t), None) if t["kind"] == "core" && t.get("appId").is_none() => {
            return Ok(CORE_COMPONENT);
        }
        (Some(t), None)
            if t["kind"] == "repository"
                && t.get("appId").is_none()
                && t.get("sourceRevision").is_none() =>
        {
            return repositories::slug(t);
        }
        _ => return Err(bad()),
    };
    let app_id = api::field(target, "appId", 128)?;
    if app_id == CORE_COMPONENT || app_id.contains('/') {
        return Err(bad());
    }
    Ok(app_id)
}

fn preparation(row: &SqliteRow, area: &str, input: &Value, target: &str) -> Result<Value> {
    // Reserve the exact request before the first network call. The browser
    // only identifies the component when resuming an interrupted operation.
    if let Some(raw) = row
        .get::<Option<&str>, _>("preparing")
        .or_else(|| row.get("incomplete"))
    {
        let saved = read_json(raw)?;
        if component(&saved)? != target
            || (input["target"]["kind"] == "repository"
                && input["target"].get("connectionId").is_some()
                && input["target"]["connectionId"] != saved["target"]["connectionId"])
        {
            return Err(conflict(
                "Сначала завершите подключение выбранного компонента",
            ));
        }
        return Ok(saved);
    }
    let mut command = json!({"requestId":api::request_id(input)?,"sessionId":area,
        "name":row.get::<&str,_>("title")});
    if input["target"]["kind"] == "repository" {
        command["target"] = json!({"kind":"repository","repository":target,
            "connectionId":api::field(&input["target"], "connectionId", 256)?});
        if let Ok(workspace) = core(row) {
            command["workspaceId"] = json!(workspace);
        }
    } else if target == CORE_COMPONENT {
        command["target"] = json!({"kind":"core"});
        if let Ok(workspace) = core(row) {
            command["workspaceId"] = json!(workspace);
        }
        if input["target"].get("sourceRevision").is_some() {
            command["target"]["sourceRevision"] =
                json!(api::field(&input["target"], "sourceRevision", 256)?);
        }
    } else {
        command["appId"] = json!(target);
    }
    if input.get("targetBranch").is_some() {
        let branch = api::field(input, "targetBranch", 1024)?.trim();
        if branch.chars().any(char::is_control) {
            return Err(bad());
        }
        command["targetBranch"] = json!(branch);
    }
    Ok(command)
}

fn component_attached(tree: &Value, command: &Value) -> bool {
    if command["target"]["kind"] == "repository" {
        return tree["state"] == "active"
            && tree["standaloneRepository"].as_str().is_some_and(|slug| {
                command["target"]["repository"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(slug))
            })
            && (command["targetBranch"].is_null()
                || tree["targetBranch"] == command["targetBranch"]);
    }
    let revision = &command["target"]["sourceRevision"];
    tree["state"] == "active"
        && tree["core"]["projectPath"].is_string()
        && (revision.is_null() || tree["core"]["sourceRevision"] == *revision)
        && (command["targetBranch"].is_null() || tree["targetBranch"] == command["targetBranch"])
}

pub(super) async fn repository(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Param(area): Param<String>,
    Json(v): Json<Value>,
) -> Reply {
    let _guard = app.views.writer(&area).await;
    let row = owned(&app, &a, &area).await?;
    let target = component(&v)?;
    if row.get::<bool, _>("completed") || row.get::<Option<&str>, _>("deletion").is_some() {
        return Err(conflict("Область закрыта для изменений"));
    }
    let pending = row.get::<Option<&str>, _>("preparing");
    let command = preparation(&row, &area, &v, target)?;
    if pending.is_none() {
        sqlx::query("UPDATE areas SET preparing=? WHERE id=?")
            .bind(command.to_string())
            .bind(&area)
            .execute(&app.db)
            .await?;
    }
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
            if problem.0.is_client_error() {
                // A failed replay after a timeout does not prove that the first
                // POST failed. Reconcile this exact owner session before unlocking.
                let mut recovered = None;
                let mut attached = false;
                let mut confirmed = false;
                if pending.is_some() {
                    let state = app
                        .bridge
                        .call(
                            &a.token,
                            Method::GET,
                            &format!("/sessions/{area}/workspaces"),
                            None,
                        )
                        .await?;
                    for tree in state["workspaces"].as_array().ok_or_else(bad)? {
                        if command.get("target").is_some() {
                            // A shared repository can have unrelated apps and
                            // pre-existing Core source. Require our own receipt.
                            confirmed |= component_attached(tree, &command)
                                && tree["operations"].as_array().is_some_and(|ops| {
                                    ops.iter().any(|op| {
                                        op["id"] == command["requestId"]
                                            && op["kind"] == "prepare"
                                            && op["state"] == "succeeded"
                                    })
                                });
                        } else {
                            attached |= tree["apps"]
                                .as_array()
                                .is_some_and(|apps| apps.iter().any(|app| app["appId"] == target));
                        }
                        let key = api::field(tree, "workspaceId", 64)?;
                        if !pulls::is_key(key)
                            || core(&row).is_ok_and(|k| k != key)
                            || recovered.as_deref().is_some_and(|k| k != key)
                        {
                            return Err(problem);
                        }
                        recovered = Some(key.to_owned());
                    }
                    app.views.invalidate().await;
                }
                sqlx::query(
                    "UPDATE areas SET incomplete=CASE WHEN ? THEN preparing ELSE incomplete END,
                     preparing=NULL,core_id=COALESCE(?,core_id) WHERE id=?",
                )
                .bind(attached)
                .bind(recovered)
                .bind(&area)
                .execute(&app.db)
                .await?;
                if confirmed && problem.0 == StatusCode::CONFLICT {
                    return ok();
                }
            }
            return Err(problem);
        }
    };
    if result["preparation"]["worktrees"]
        .as_array()
        .is_some_and(Vec::is_empty)
        && result["preparation"]["complete"] == false
    {
        sqlx::query("UPDATE areas SET incomplete=preparing,preparing=NULL WHERE id=?")
            .bind(&area)
            .execute(&app.db)
            .await?;
        return Err(conflict(
            "Не удалось подключить исходники приложения. Проверьте доступ к репозиторию.",
        ));
    }
    let core_id = result["workspaceId"]
        .as_str()
        .filter(|s| pulls::is_key(s))
        .ok_or_else(|| {
            conflict("Core не подтвердил подготовку рабочей области. Повторите подключение.")
        })?;
    if core(&row).is_ok_and(|stored| stored != core_id) {
        return Err(conflict("Изменился идентификатор рабочей области Core"));
    }
    if command.get("target").is_some() && !component_attached(&result, &command) {
        return Err(conflict(
            "Core не подтвердил подключение выбранного компонента",
        ));
    }
    // Keep Core's exact request UUID for incomplete multi-source allocations.
    // Unlike an uncertain response this is a confirmed, usable set of trees.
    let incomplete = result["preparation"]["complete"] == false;
    sqlx::query("UPDATE areas SET core_id=?,incomplete=CASE WHEN ? THEN preparing END,preparing=NULL,updated=? WHERE id=?")
        .bind(core_id)
        .bind(incomplete)
        .bind(now())
        .bind(&area)
        .execute(&app.db)
        .await?;
    app.views.invalidate().await;
    if incomplete {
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
                            | "preparationReleased"
                            | "coreInstance"
                            | "coreSourceRevision"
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
    if kind == "apply" {
        owned(&app, &a, &area).await?;
        if !app.views.applying.lock().await.insert(area.clone()) {
            return Err(conflict("Подготовка компонентов уже выполняется"));
        }
        // A dropped HTTP response must not cancel Core's preparation. Keep the
        // writer through completion, including when the user closes the panel.
        return tokio::spawn(async move {
            let _guard = app.views.writer(&area).await;
            let result = async {
                let row = owned(&app, &a, &area).await?;
                require_idle(&row)?;
                app.bridge.apply_activation(&a.token, core(&row)?, &v).await
            }
            .await;
            app.views.invalidate().await;
            app.views.applying.lock().await.remove(&area);
            result?;
            ok()
        })
        .await
        .map_err(|_| conflict("Проверьте состояние переключения в рабочей области"))?;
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
    let mut active = trees(&app, &a, &area, core).await?;
    active.retain(|t| {
        !t["standaloneRepository"].is_string()
            || t["core"].is_object()
            || t["apps"].as_array().is_some_and(|apps| !apps.is_empty())
            || t["serviceSources"]
                .as_array()
                .is_some_and(|s| !s.is_empty())
    });
    if active.is_empty() || active.len() > 16 {
        return Err(conflict(
            "Для окружения требуется от 1 до 16 активных рабочих копий",
        ));
    }
    let mut ids: Vec<_> = active
        .iter()
        .map(|t| api::field(t, "id", 64))
        .collect::<Result<_>>()?;
    ids.sort_unstable();
    let mut command = json!({"requestId":api::request_id(&v)?,"label":api::field(&v,"label",480)?.trim(),
        "worktreeIds":ids,"mode":"current","context":{"workspaceId":core,"sessionId":area}});
    // Resolve the repository-relative project on the host. A container
    // cannot interpret the host's paths, nor can the browser select one.
    let mut bound = active.iter().filter(|tree| tree["core"].is_object());
    if let Some(tree) = bound.next() {
        if bound.next().is_some() {
            return Err(conflict("В области несколько рабочих копий ядра"));
        }
        command["mode"] = json!("source");
        command["coreWorktreeId"] = tree["id"].clone();
    }
    if let Some(reviewed) = v.get("digest")
        && *reviewed != providers::fingerprint(&command)
    {
        return Err(conflict(
            "Состав области изменился. Откройте установку окружения заново.",
        ));
    }
    let env = app.bridge.install_environment(&a.token, &command).await?;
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

async fn delete_details(app: &App, a: &Actor, core: &str) -> Result<Option<Value>> {
    let details = app
        .bridge
        .call(
            &a.token,
            Method::GET,
            &format!("/workspace-inspection/{core}/delete/details"),
            None,
        )
        .await;
    if !matches!(details, Err(Problem(StatusCode::NOT_FOUND, _))) {
        return details.map(Some);
    }

    // Another client can delete a shared workspace. A 404 on the details
    // route alone is ambiguous, so check the user's uncached inventory too.
    let view = app
        .bridge
        .call(&a.token, Method::GET, "/workspace-inspection", None)
        .await?;
    let absent = view["workspaces"].as_array().is_some_and(|items| {
        items.iter().all(|ws| {
            ws["id"]
                .as_str()
                .is_some_and(|id| pulls::is_key(id) && id != core)
        })
    });
    if !absent {
        return Err(conflict("Core не подтвердил отсутствие рабочей области"));
    }
    Ok(None)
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
    let plan = delete_details(&app, &a, core).await?;
    Ok(Json(plan.unwrap_or_else(|| json!({"localOnly":true}))))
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
    // Never turn a local confirmation into a Core deletion, even if the
    // workspace has reappeared since review. Check before locking SQLite.
    let target = match v.get("localOnly") {
        Some(Value::Bool(true)) => {
            require_idle(&row)?;
            if delete_details(&app, &a, core(&row)?).await?.is_some() {
                return Err(conflict(
                    "Область снова доступна в Core. Проверьте условия удаления заново.",
                ));
            }
            app.views.invalidate().await;
            None
        }
        None | Some(Value::Bool(false)) => core(&row).ok(),
        _ => return Err(bad()),
    };
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    ensure_quiet(&mut tx, &area, false).await?;
    if let Some(core) = target {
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
        let result = if result.as_ref().is_err_and(|e| e.0.is_client_error()) {
            // In particular a lost response may follow a successful removal.
            // A status receipt belongs to this user and exact operation UUID.
            let status = app
                .bridge
                .call(
                    &a.token,
                    Method::GET,
                    &format!("/workspace-inspection/{core}/delete/status?requestId={request}"),
                    None,
                )
                .await;
            match status {
                Ok(receipt)
                    if receipt["workspaceId"] == core
                        && receipt["requestId"] == request
                        && receipt["state"] == "removed" =>
                {
                    Ok(receipt)
                }
                Err(Problem(StatusCode::NOT_FOUND, _)) => {
                    sqlx::query("UPDATE areas SET deletion=NULL WHERE id=?")
                        .bind(&area)
                        .execute(&app.db)
                        .await?;
                    result
                }
                _ => result,
            }
        } else {
            result
        };
        match result {
            Err(problem) => {
                return Err(problem);
            }
            Ok(r) if r["state"] != "removed" => {
                let reason = workflow::deletion_reason(&r);
                return Ok(Json(
                    json!({"ok":false,"state":r["state"],"requestId":request,"error":reason}),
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
