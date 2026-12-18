//! A continuation reuses the successful MCP opening, never the latest
//! arbitrary executor of a chat. Core separately verifies principal ownership.
use super::*;
use sqlx::{SqliteConnection, sqlite::SqliteRow};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Continuation {
    session_id: String,
    expected_revision: String,
}

// The same test gates discovery, transactional admission and the worker's PUT.
// During delivery exclude only this request's own provisional job from the
// reviewed revision. A manual message permanently breaks the external chain.
async fn source(
    db: &mut SqliteConnection,
    session: &str,
    owner: &str,
    expected: i64,
    current: Option<&str>,
) -> Result<SqliteRow> {
    let row = sqlx::query(
        "SELECT l.profile,l.revision,j.selection,j.binding,p.data,x.connection_id,x.binding_revision,
          a.revision AS access, s.instructions, pending.command IS NOT NULL AS prepared,
          (SELECT value->>'text' FROM json_each(pending.command,'$.context') WHERE value->>'id'='general') AS pending_instructions,
          (SELECT value->>'text' FROM json_each(j.command,'$.context') WHERE value->>'id'='general') AS instructions_at_start,
          (SELECT MAX(h.revision) FROM jobs t JOIN history_jobs h ON h.job=t.id
           WHERE t.chat=c.id AND t.session_id=c.id AND t.id IS NOT ?3) AS version,
          c.session_id IS c.id AND c.paused=0 AND c.binding=j.binding AND c.selection=j.selection
          AND j.session_id=c.id AND j.state='succeeded' AND j.snapshot->>'state'='succeeded'
          AND j.command->>'configurationRevision' IS NOT NULL
          AND NOT EXISTS(SELECT 1 FROM area_chats WHERE chat=c.id)
          AND NOT EXISTS(SELECT 1 FROM chat_links WHERE child=c.id)
          AND NOT EXISTS(SELECT 1 FROM open_decisions WHERE chat=c.id)
          AND NOT EXISTS(
            SELECT 1 FROM jobs t LEFT JOIN external_launches e ON e.job=t.id AND e.owner=c.owner
            WHERE t.chat=c.id AND (
              e.job IS NULL OR t.session_id IS NOT c.id OR t.binding IS NOT j.binding
              OR t.selection IS NOT j.selection OR t.context!='none'
              OR (t.id IS NOT ?3 AND t.state!='succeeded'
                  AND NOT (t.state='cancelled' AND t.command IS NULL))
            )
          ) AS eligible
         FROM external_launches l JOIN jobs j ON j.id=l.job AND j.chat=l.job
         JOIN chats c ON c.id=j.chat AND c.owner=l.owner
         LEFT JOIN settings s ON s.owner=c.owner
         LEFT JOIN jobs pending ON pending.id=?3
         LEFT JOIN profiles p ON p.id=l.profile AND p.owner=c.owner
         LEFT JOIN external_direct_launches x ON x.job=j.id
         LEFT JOIN external_connection_access a ON a.connection_id=x.connection_id AND a.owner=c.owner
         WHERE l.job=?1 AND l.owner=?2",
    )
    .bind(session)
    .bind(owner)
    .bind(current)
    .fetch_optional(db)
    .await?
    .ok_or_else(missing)?;
    if row.get::<Option<bool>, _>("eligible") != Some(true)
        || row.get::<Option<i64>, _>("version") != Some(expected)
    {
        return Err(conflict());
    }
    let opening = row.get::<Option<&str>, _>("instructions_at_start");
    // Upgrades can change the built-in text. Only recognize known defaults
    // when no settings exist. Even an explicit empty edit must still match.
    let saved = row.get::<Option<&str>, _>("instructions");
    let effective = saved.unwrap_or(crate::api::DEFAULT_INSTRUCTIONS);
    let general = (!effective.trim().is_empty()).then_some(effective);
    let previous_default =
        saved.is_none() && opening == Some(crate::api::DEFAULT_INSTRUCTIONS_PRE_017);
    if opening != general && !previous_default {
        return Err(conflict());
    }
    // A prepared command may have survived a restart. Its original digest
    // must remain valid, so fence a stale PUT instead of changing the body.
    if row.get::<bool, _>("prepared")
        && row.get::<Option<&str>, _>("pending_instructions") != general
    {
        return Err(conflict());
    }
    let selection = crate::read_json(row.get("selection"))?;
    let binding = crate::read_json(row.get("binding"))?;
    let profile = row.get::<&str, _>("profile");
    let skills = if profile.is_empty() {
        let version = row
            .get::<Option<&str>, _>("binding_revision")
            .ok_or_else(conflict)?;
        if row.get::<Option<&str>, _>("access") != Some(version)
            || selection["connectionId"].as_str() != row.get::<Option<&str>, _>("connection_id")
            || !selection["profileId"].is_null()
        {
            return Err(conflict());
        }
        json!([])
    } else {
        let raw = row.get::<Option<&str>, _>("data").ok_or_else(conflict)?;
        let data = crate::read_json(raw)?;
        if delegation::revision(raw) != row.get::<i64, _>("revision")
            || data["mcpLaunch"] != true
            || selection["profileId"] != profile
            || ["connectionId", "model", "effort"]
                .iter()
                .any(|key| data[*key] != selection[*key])
        {
            return Err(conflict());
        }
        crate::tools::skill_ids(&data)?
    };
    if !crate::tools::same_skills(&binding, &skills)
        || providers::fingerprint(&providers::qualified(
            &binding["provider"],
            &binding["connection"],
        )) != selection["connectionId"]
    {
        return Err(conflict());
    }
    Ok(row)
}

pub(in crate::external) async fn available(
    db: &mut SqliteConnection,
    session: &str,
    owner: &str,
    revision: i64,
) -> bool {
    source(db, session, owner, revision, None).await.is_ok()
}

pub(crate) async fn check_continuation(db: &sqlx::SqlitePool, job: &str) -> crate::Result<()> {
    let (session, owner, revision) = sqlx::query_as::<_, (String, String, i64)>(
        "SELECT j.chat,l.owner,r.revision FROM external_continuations r JOIN jobs j ON j.id=r.job
         JOIN external_launches l ON l.job=r.job WHERE r.job=?",
    )
    .bind(job)
    .fetch_one(db)
    .await?;
    let mut conn = db.acquire().await?;
    match source(&mut conn, &session, &owner, revision, Some(job)).await {
        Ok(_) => Ok(()),
        Err(Fault(code, _, _)) if code.is_server_error() => Err(providers::unavailable()),
        Err(_) => Err(crate::conflict(delegation::CONTINUATION_REVOKED)),
    }
}

pub(super) async fn start(app: &App, caller: &Caller, input: &Value) -> Result<Value> {
    if !input["continuation"].is_object()
        || input.as_object().ok_or_else(invalid)?.keys().any(|k| {
            !matches!(
                k.as_str(),
                "provider" | "requestId" | "prompt" | "continuation"
            )
        })
    {
        return Err(invalid());
    }
    let choice: Continuation =
        serde_json::from_value(input["continuation"].clone()).map_err(|_| invalid())?;
    let session = uuid(&input["continuation"]["sessionId"])?;
    let expected = choice
        .expected_revision
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == choice.expected_revision)
        .ok_or_else(invalid)?;
    let resources = caller.actor["resourceIds"].as_array().ok_or_else(denied)?;
    let [run, original] = resources.as_slice() else {
        return Err(denied());
    };
    let id = uuid(run)?;
    if original != &session || id == session || session != choice.session_id {
        return Err(denied());
    }
    let prompt = prompt(input)?;
    let request = uuid(&input["requestId"])?;
    let fingerprint = providers::fingerprint(&json!([
        caller.user,
        caller.actor["principalId"],
        request,
        "continuation",
        session,
        expected,
        prompt
    ]));
    caller.revalidate(app).await?;
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    if !replay(&mut tx, &id, &session, &fingerprint).await? {
        let row = source(&mut tx, &session, &caller.user, expected, None).await?;
        let binding = crate::read_json(row.get("binding"))?;
        sqlx::query(
            "INSERT INTO jobs(id,chat,selection,text,context,state,reason,session_id,binding)
            VALUES(?,?,?,?,'none','queued','Ожидает запуска',?,?)",
        )
        .bind(&id)
        .bind(&session)
        .bind(row.get::<&str, _>("selection"))
        .bind(prompt)
        .bind(&session)
        .bind(row.get::<&str, _>("binding"))
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO external_launches(job,owner,fingerprint,profile,revision) VALUES(?,?,?,?,?)")
            .bind(&id).bind(&caller.user).bind(fingerprint).bind(row.get::<&str,_>("profile")).bind(row.get::<i64,_>("revision"))
            .execute(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO external_direct_launches(job,connection_id,binding_revision)
            SELECT ?,connection_id,binding_revision FROM external_direct_launches WHERE job=?",
        )
        .bind(&id)
        .bind(&session)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO external_continuations(job,revision) VALUES(?,?)")
            .bind(&id)
            .bind(expected)
            .execute(&mut *tx)
            .await?;
        retain_grant(
            &mut tx,
            &id,
            grants::retain(app, caller, &id, Some(&binding["provider"])),
        )
        .await?;
    }
    tx.commit().await?;
    app.wake.notify_one();
    Ok(
        json!({"conversation":{"provider":caller.provider,"id":session},"run":{"provider":caller.provider,"id":id}}),
    )
}
