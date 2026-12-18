//! Recover the originating conversation when an admitted native session
//! prepares source through Core MCP. The tool transcript is only a wake-up
//! signal. Core must prove the relationship from its own admission receipts.
use super::*;

// A completed preparation can also add a component to an already linked
// workspace. Refresh its inventory after commit, even without origin recovery.
pub async fn observe(
    db: &mut SqliteConnection,
    job: &str,
    snapshot: &Value,
    state: &str,
) -> Result<bool> {
    let terminal = matches!(state, "failed" | "cancelled" | "succeeded");
    let preparation = snapshot["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|tool| {
            let name = tool["name"].as_str().unwrap_or("").to_ascii_lowercase();
            name.contains("workspace") && name.contains("prepare")
        });
    if !terminal && !preparation {
        return Ok(false);
    }
    sqlx::query("INSERT OR IGNORE INTO area_discovery(job)
        SELECT j.id FROM jobs j LEFT JOIN area_chats m ON m.chat=j.chat LEFT JOIN areas w ON w.id=m.area
        WHERE j.id=? AND w.core_id IS NULL AND EXISTS(
          SELECT 1 FROM json_each(j.command,'$.mcp.targets') WHERE json_extract(value,'$.target.kind')='core')")
        .bind(job).execute(db).await?;
    Ok(terminal && preparation)
}

pub async fn serve(app: App) {
    loop {
        let users = app.credentials.lock().await.clone();
        for (user, token) in users {
            let next=sqlx::query_scalar::<_,String>("SELECT d.job FROM area_discovery d JOIN jobs j ON d.job=j.id JOIN chats c ON c.id=j.chat
                 WHERE c.owner=? AND d.retry_at<=unixepoch() ORDER BY j.seq LIMIT 1").bind(&user).fetch_optional(&app.db).await;
            let Ok(Some(job)) = next else { continue };
            let Ok((actor, _)) = auth::verify(&app, &token).await else {
                continue;
            };
            if actor.user != user {
                continue;
            }
            let done = matches!(recover(&app, &actor, &job).await, Ok(true));
            let _ = if done {
                sqlx::query("DELETE FROM area_discovery WHERE job=?")
                    .bind(&job)
                    .execute(&app.db)
                    .await
            } else {
                sqlx::query("UPDATE area_discovery SET attempts=attempts+1,retry_at=unixepoch()+min(60,5*(attempts+1)) WHERE job=?")
                    .bind(&job).execute(&app.db).await
            };
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

pub(crate) async fn recover(app: &App, a: &Actor, job: &str) -> Result<bool> {
    let Some(row)=sqlx::query("SELECT j.session_id,j.chat,j.binding,j.snapshot,j.state,c.title,w.id area,w.core_id,w.preparing,w.deletion,d.attempts
        FROM area_discovery d JOIN jobs j ON j.id=d.job JOIN chats c ON j.chat=c.id
        LEFT JOIN area_chats m ON m.chat=c.id LEFT JOIN areas w ON w.id=m.area WHERE j.id=? AND c.owner=?")
        .bind(job).bind(&a.user).fetch_optional(&app.db).await? else{return Ok(true)};
    if row.get::<Option<&str>, _>("core_id").is_some()
        || row.get::<Option<&str>, _>("deletion").is_some()
        || row.get::<i64, _>("attempts") >= 8
    {
        return Ok(true);
    }
    if row.get::<Option<&str>, _>("preparing").is_some() {
        return Ok(false);
    }
    let provider = &read_json(row.get("binding"))?["provider"];
    let sid = row.get::<&str, _>("session_id");
    let chat = row.get::<&str, _>("chat");
    let member = row.get::<Option<&str>, _>("area");
    // Stable across recovery and process restarts. IDs are independently
    // namespaced in areas and chats.
    let area = member.unwrap_or(chat);
    let view = pulls::inventory(app, a).await?;
    let Some(ws) = view["workspaces"]
        .as_array()
        .ok_or_else(bad)?
        .iter()
        .find(|ws| {
            ws["owner"]["kind"] == "assistant"
                && ws["owner"]["reference"] == sid
                && ws["owner"]["appId"] == provider["appId"]
                && ws["participation"]["sessions"]
                    .as_array()
                    .is_some_and(|sessions| {
                        sessions.iter().any(|s| {
                            s["userId"] == a.user
                                && s["appId"] == provider["appId"]
                                && s["sessionId"] == sid
                                && s["attached"] == true
                        })
                    })
        })
    else {
        return Ok(
            !matches!(row.get::<&str, _>("state"), "running" | "stopping")
                && row.get::<i64, _>("attempts") >= 2,
        );
    };
    let core = api::field(ws, "id", 64)?;
    if core.len() != 64 || !core.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let snapshot = read_json(row.get("snapshot"))?;
    let generation = api::field(&snapshot, "generation", 256)?;
    let title: String = row
        .get::<&str, _>("title")
        .chars()
        .filter(|c| !c.is_control())
        .take(95)
        .collect();
    let command = json!({"requestId":id(),"expectedRevision":ws["participation"]["revision"],
        "title":title,"viewerPath":format!("/?chat={chat}"),"provider":provider,"providerSessionId":sid,
        "runs":{(job):generation}});
    let _guard = app.views.writer(area).await;
    let valid:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM chats c LEFT JOIN area_chats m ON m.chat=c.id
          LEFT JOIN areas w ON w.id=m.area WHERE c.id=? AND c.owner=? AND m.area IS ? AND w.core_id IS NULL
          AND w.preparing IS NULL AND w.deletion IS NULL)")
        .bind(chat).bind(&a.user).bind(member).fetch_one(&app.db).await?;
    if !valid {
        return Ok(false);
    }
    let association = app
        .bridge
        .call(
            &a.token,
            Method::POST,
            &format!("/sessions/{area}/workspace-association/{core}/recover-origin"),
            Some(&command),
        )
        .await?;
    if association["workspace"]["id"] != core
        || !association["workspace"]["sessions"]
            .as_array()
            .is_some_and(|sessions| {
                sessions.iter().any(|s| {
                    s["userId"] == a.user
                        && s["appId"] == APP_ID
                        && s["sessionId"] == area
                        && s["attached"] == true
                        && s["currentInstallation"] == true
                })
            })
    {
        return Err(conflict("Core не подтвердил связь с рабочей областью"));
    }
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    if member.is_none() {
        let name = ws["name"].as_str().unwrap_or(&title);
        sqlx::query("INSERT INTO areas(id,owner,title,core_id,updated) VALUES(?,?,?,?,?)")
            .bind(area)
            .bind(&a.user)
            .bind(name)
            .bind(core)
            .bind(now())
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO area_chats(area,chat) VALUES(?,?)")
            .bind(area)
            .bind(chat)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query(
            "UPDATE areas SET core_id=?,updated=? WHERE id=? AND owner=? AND core_id IS NULL",
        )
        .bind(core)
        .bind(now())
        .bind(area)
        .bind(&a.user)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    app.views.invalidate().await;
    Ok(true)
}
