use super::*;

fn supported(input: &Value) -> Result<()> {
    if array(&input["requiredCapabilities"])
        .iter()
        .any(|v| !CAPS.contains(&v.as_str().unwrap_or("")))
    {
        return Err(UNSUPPORTED);
    }
    Ok(())
}
pub async fn create(app: &App, auth: &Auth, sid: &str, input: Value) -> Result<Value> {
    supported(&input)?;
    let config = &input["configuration"];
    let stored: Option<String> =
        sqlx::query_scalar("SELECT digest FROM sessions WHERE id=? AND owner=?")
            .bind(sid)
            .bind(&auth.owner)
            .fetch_optional(&app.db)
            .await?;
    if let Some(hash) = stored {
        if auth.hash != hash {
            return Err(CONFLICT);
        }
        return read(&mut *app.db.acquire().await?, auth, sid).await;
    }
    let connection = &config["connection"];
    let a = accounts::get(app, "agent", string(&connection["id"])?).await?;
    if connection["revision"] != a.revision {
        return Err(CONFLICT);
    }
    if config["approvalMode"] == "autonomous"
        || (crate::APP_ID == "haas.codex-provider" && config["nativeTools"] == "none")
        || (CAPS.contains(&"subagents.native") && config["subagents"]["enabled"] == false)
        || config["predictions"]["enabled"] == true
    {
        return Err(UNSUPPORTED);
    }
    let skills = if array(&config["skills"]).is_empty() {
        json!({"skills":[]})
    } else {
        let snapshot=app.service("/agent/skills/snapshots",&json!({"admissionRef":auth.actor["admissionRef"],"configurationId":sid,"requestId":sid,"skills":config["skills"]})).await?;
        if !snapshot["path"].is_string()
            || array(&snapshot["skills"]).len() != array(&config["skills"]).len()
        {
            return Err(DENIED);
        }
        snapshot
    };
    sqlx::query("INSERT INTO sessions(id,owner,digest,configuration,skills) VALUES(?,?,?,?,?) ON CONFLICT DO NOTHING")
        .bind(sid).bind(&auth.owner).bind(&auth.hash).bind(config.to_string()).bind(skills.to_string()).execute(&app.db).await?;
    let hash: Option<String> =
        sqlx::query_scalar("SELECT digest FROM sessions WHERE id=? AND owner=?")
            .bind(sid)
            .bind(&auth.owner)
            .fetch_optional(&app.db)
            .await?;
    if hash.as_ref() != Some(&auth.hash) {
        return Err(CONFLICT);
    }
    read(&mut *app.db.acquire().await?, auth, sid).await
}
pub async fn read(db: &mut SqliteConnection, auth: &Auth, sid: &str) -> Result<Value> {
    let row=sqlx::query("SELECT *, (SELECT id FROM runs WHERE session=? AND terminal=0) AS active FROM sessions WHERE owner=? AND id=?")
        .bind(sid).bind(&auth.owner).bind(sid).fetch_optional(db).await?.ok_or(MISSING)?;
    let config: Value = serde_json::from_str(row.get("configuration"))?;
    let skills: Value = serde_json::from_str(row.get("skills"))?;
    let hash = digest(json!({"configuration":config,"skills":skills["skills"]}).to_string());
    Ok(
        json!({"ref":auth.reference(sid),"revision":row.get::<i64,_>("revision").to_string(),"configurationRevision":"1",
        "configurationDigest":hash,"configuration":config,"resolvedSkills":skills["skills"],
        "nativeState":if row.get::<Option<String>,_>("thread").is_none(){"not_created"}else{"available"},
        "activeRun":row.get::<Option<String>,_>("active").map(|v|auth.reference(&v))}),
    )
}
pub async fn list(app: &App, auth: &Auth, params: &HashMap<String, String>) -> Result<Value> {
    let mut db = app.db.acquire().await?;
    let cursor = params.get("cursor").map(String::as_str).unwrap_or("");
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM sessions WHERE owner=? AND id>? ORDER BY id LIMIT 101")
            .bind(&auth.owner)
            .bind(cursor)
            .fetch_all(&mut *db)
            .await?;
    let mut sessions = vec![];
    for sid in ids {
        sessions.push(read(&mut db, auth, &sid).await?)
    }
    let mut q = params.clone();
    q.remove("cursor");
    page("sessions", sessions, &q)
}
pub async fn snapshot(db: &mut SqliteConnection, auth: &Auth, run: &str) -> Result<Value> {
    let data: String =
        sqlx::query_scalar("SELECT snapshot FROM runs WHERE id=? AND owner=? AND discarded=0")
            .bind(run)
            .bind(&auth.owner)
            .fetch_optional(db)
            .await?
            .ok_or(MISSING)?;
    let s: Value = serde_json::from_str(&data)?;
    if !auth.actor["sessionId"].is_null() && auth.actor["sessionId"] != s["sessionId"] {
        return Err(DENIED);
    }
    Ok(s)
}
pub struct Job {
    pub auth: Value,
    pub owner: String,
    pub session: Value,
    pub input: Value,
    pub thread: Option<String>,
    pub skills: Value,
    pub snapshot: Value,
}
pub async fn start(
    app: &App,
    auth: &Auth,
    sid: &str,
    run: &str,
    mut input: Value,
) -> Result<Value> {
    supported(&input)?;
    string(&auth.actor["admissionRef"])?;
    if !array(&input["mcp"]["connections"]).is_empty()
        || !input["limits"]["maxToolCalls"].is_null()
        || !input["limits"]["maxOutputTokens"].is_null()
    {
        return Err(UNSUPPORTED);
    }
    // File-backed connections can change outside SQLite. Match the settings
    // lock order and keep the revision stable until the run is visible.
    let _guard = accounts::MUTATION.lock().await;
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    if let Some(row) = sqlx::query("SELECT digest,session,owner FROM runs WHERE id=?")
        .bind(run)
        .fetch_optional(&mut *tx)
        .await?
    {
        if row.get::<&str, _>("digest") != auth.hash
            || row.get::<&str, _>("session") != sid
            || row.get::<&str, _>("owner") != auth.owner
        {
            return Err(CONFLICT);
        }
        return snapshot(&mut tx, auth, run).await;
    }
    let s = read(&mut tx, auth, sid).await?;
    if !s["activeRun"].is_null()
        || s["revision"] != input["expectedSessionRevision"]
        || input["configurationRevision"] != "1"
        || (!auth.actor["configurationDigest"].is_null()
            && s["configurationDigest"] != auth.actor["configurationDigest"])
        || input["continuation"]
            != if s["nativeState"] == "available" {
                "resume"
            } else {
                "start"
            }
    {
        return Err(CONFLICT);
    }
    let account = &s["configuration"]["connection"];
    let account_id = string(&account["id"])?;
    let revision = string(&account["revision"])?;
    if !accounts::agent_enabled(app, &mut tx, account_id, revision).await? {
        return Err(CONFLICT);
    }
    let busy: i64 = sqlx::query_scalar("SELECT count(*) FROM runs WHERE terminal=0")
        .fetch_one(&mut *tx)
        .await?;
    if busy >= 8 {
        return Err(Problem(
            StatusCode::CONFLICT,
            "provider_busy",
            "Все слоты провайдера заняты.",
        ));
    }
    let reservation=sqlx::query("SELECT c.* FROM controls c JOIN runs r ON r.id=c.run WHERE c.continuation=? AND r.owner=? AND r.session=?")
        .bind(run).bind(&auth.owner).bind(sid).fetch_optional(&mut *tx).await?;
    let answer = &input["input"]["decisionResponseRef"];
    if let Some(r) = reservation {
        if answer["requestId"] != r.get::<&str, _>("id")
            || answer["runId"] != r.get::<&str, _>("run")
        {
            return Err(CONFLICT);
        }
        input["input"] = json!({"text":r.get::<&str,_>("answer")});
        sqlx::query("UPDATE controls SET receipt=json_set(receipt,'$.continuation.state','admitted') WHERE continuation=?").bind(run).execute(&mut *tx).await?;
    } else if !answer.is_null() {
        return Err(CONFLICT);
    }
    if string(&input["input"]["text"]).is_err() && array(&input["input"]["attachments"]).is_empty()
    {
        return Err(INVALID);
    }
    let row = sqlx::query("SELECT thread,skills FROM sessions WHERE id=?")
        .bind(sid)
        .fetch_one(&mut *tx)
        .await?;
    let snap = json!({"ref":auth.reference(run),"sessionId":sid,"generation":id(),"revision":"1","state":"queued","phase":"preparing",
        "liveInput":false,"stopConfirmed":false,"freshness":"current","observedAt":now(),"configurationRevision":"1",
        "lastSequence":"0","cursor":"0","pending":[],"messages":[],"tools":[],"outputs":[],"agents":[],
        "effects":{"certainty":"known","unresolvedCallIds":[]}});
    sqlx::query("INSERT INTO runs(id,owner,session,account,admission,digest,snapshot,workspace) VALUES(?,?,?,?,?,?,?,?)")
        .bind(run).bind(&auth.owner).bind(sid).bind(account_id).bind(string(&auth.actor["admissionRef"])?).bind(&auth.hash).bind(snap.to_string()).bind(!array(&input["resources"]).is_empty()).execute(&mut *tx).await?;
    sqlx::query("UPDATE sessions SET revision=revision+1 WHERE id=?")
        .bind(sid)
        .execute(&mut *tx)
        .await?;
    let job = Job {
        auth: auth.actor.clone(),
        owner: auth.owner.clone(),
        session: s,
        input,
        thread: row.get("thread"),
        skills: serde_json::from_str(row.get("skills"))?,
        snapshot: snap.clone(),
    };
    let (send, recv) = mpsc::channel(24);
    let mut active = app.active.commands.lock().await;
    tx.commit().await?;
    active.insert(run.to_owned(), send);
    tokio::spawn(worker::launch(app.clone(), job, recv));
    Ok(snap)
}
