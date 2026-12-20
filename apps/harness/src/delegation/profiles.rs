//! Profile setup for a Core-authorized operator turn. Launch consent stays in the UI.
use super::*;
use serde::Deserialize;

async fn directory_revision(db: &mut SqliteConnection, owner: &str) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT revision FROM profile_directories WHERE owner=?")
            .bind(owner)
            .fetch_optional(db)
            .await?
            .unwrap_or(0),
    )
}

fn only(input: &Value, key: &str) -> Result<()> {
    if input
        .as_object()
        .is_some_and(|fields| fields.keys().all(|k| k == key))
    {
        Ok(())
    } else {
        Err(bad())
    }
}

pub(super) async fn list(app: &App, owner: &str, input: &Value) -> Result<Value> {
    only(input, "profileId")?;
    let selected = input
        .get("profileId")
        .map(|_| api::field(input, "profileId", 64))
        .transpose()?;
    let mut tx = app.db.begin().await?;
    let directory = directory_revision(&mut tx, owner).await?;
    // Private profiles affect the revision, but never appear in chat discovery.
    let rows = sqlx::query_as::<_, (String, String)>(
        "SELECT id,data FROM profiles WHERE owner=? AND json_type(data,'$.mcpLaunch')='true'
         AND (? IS NULL OR id=?) ORDER BY rowid LIMIT 501",
    )
    .bind(owner)
    .bind(selected)
    .bind(selected)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut profiles = Vec::new();
    for (id, raw) in rows.iter().take(500) {
        let p = read_json(raw)?;
        profiles
            .push(json!({"id":id,"name":p["name"],"model":p["model"],"revision":revision(raw)}));
    }
    if selected.is_some() {
        let profile = profiles.pop().ok_or_else(missing)?;
        return Ok(json!({"directoryRevision":directory,"profile":profile}));
    }
    Ok(json!({"directoryRevision":directory,"profiles":profiles,"truncated":rows.len()>500}))
}

pub(super) async fn options(app: &App, actor: &Actor, input: &Value) -> Result<Value> {
    only(input, "connectionId")?;
    let connections = external::profile_connections(app, actor).await?;
    if input.get("connectionId").is_some() {
        let id = api::field(input, "connectionId", 128)?;
        let c = connections
            .iter()
            .find(|c| c["connectionId"] == id)
            .ok_or_else(missing)?;
        return Ok(json!({"connectionId":id,"models":c["models"]}));
    }
    let choices: Vec<_> = connections
        .iter()
        .map(|c| json!({"id":c["connectionId"],"name":c["name"],"providerName":c["providerName"]}))
        .collect();
    Ok(json!({"connections":choices}))
}

pub(super) async fn skills(app: &App, input: &Value) -> Result<Value> {
    only(input, "includeSourceConnections")?;
    if input
        .get("includeSourceConnections")
        .is_some_and(|v| v != false)
    {
        return Err(bad());
    }
    let library = tools::installed_skills(app).await?;
    let available = library["skills"]
        .as_array()
        .ok_or_else(providers::unavailable)?;
    let skills: Vec<_> = available
        .iter()
        .take(500)
        .map(|s| json!({"id":s["id"],"name":s["name"]}))
        .collect();
    Ok(json!({"skills":skills,"truncated":available.len()>skills.len()}))
}

// Separate from browser input. Reject consent fields (even false), owner, IDs,
// and any future UI-only settings at both levels of the workflow request.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Create {
    expected_revision: i64,
    profile: Draft,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Draft {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    instructions: String,
    connection_id: Option<String>,
    model: Option<String>,
    reasoning_effort: Option<String>,
    #[serde(default)]
    skill_ids: Vec<String>,
}

impl Draft {
    fn build(self, current: &Value) -> Result<Value> {
        if self.name.encode_utf16().count() > 100
            || self.instructions.encode_utf16().count() > 8000
            || self
                .model
                .as_ref()
                .is_some_and(|m| m.encode_utf16().count() > 256)
        {
            return Err(bad());
        }
        let connection = self
            .connection_id
            .as_deref()
            .or(current["connectionId"].as_str())
            .ok_or_else(bad)?;
        let model = match self.model.as_deref() {
            Some(model) => model,
            None if current["connectionId"] == connection => api::field(current, "model", 512)?,
            None => return Err(bad()),
        };
        let effort = self.reasoning_effort.as_deref().or_else(|| {
            if self.model.is_none() {
                current["effort"].as_str()
            } else {
                None
            }
        });
        api::profile(
            json!({
                "name":self.name, "description":self.description, "instructions":self.instructions,
                "connectionId":connection, "model":model, "effort":effort,
                "skillIds":self.skill_ids, "mcpLaunch":false
            }),
            &id(),
        )
    }
}

async fn grant(db: &mut SqliteConnection, owner: &str, connection: &str) -> Result<String> {
    sqlx::query_scalar(
        "SELECT revision FROM external_connection_access WHERE owner=? AND connection_id=?",
    )
    .bind(owner)
    .bind(connection)
    .fetch_optional(db)
    .await?
    .ok_or_else(auth::denied)
}

pub(super) async fn create(app: &App, actor: &Actor, job: &str, input: &Value) -> Result<Value> {
    let request: Create = serde_json::from_value(input.clone()).map_err(|_| bad())?;
    if request.expected_revision < 0 {
        return Err(bad());
    }
    let owner = &actor.user;
    let raw: String = sqlx::query_scalar("SELECT selection FROM jobs WHERE id=?")
        .bind(job)
        .fetch_one(&app.db)
        .await?;
    let current = read_json(&raw)?;
    let profile = request.profile.build(&current)?;
    let connection = api::field(&profile, "connectionId", 128)?;
    // Reusing this turn's selection grants no new access to its connection.
    // Other connections need the owner's direct approval on both sides of discovery.
    let approval = if current["connectionId"] == connection {
        None
    } else {
        let mut db = app.db.acquire().await?;
        Some(grant(&mut db, owner, connection).await?)
    };
    providers::resolve(app, actor, &profile).await?;
    tools::platform::validate_skills(app, &profile["skillIds"]).await?;

    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await?;
    let workflow: String = sqlx::query_scalar(
        "SELECT w.workflow FROM workflow_admissions w JOIN jobs j ON j.id=w.job
         JOIN chats c ON c.id=j.chat WHERE j.id=? AND c.owner=? AND j.state IN ('starting','running')"
    ).bind(job).bind(owner).fetch_optional(&mut *tx).await?.ok_or_else(auth::denied)?;
    require_tool(
        &mut *tx,
        owner,
        &installation().ok_or_else(auth::denied)?,
        &read_json(&workflow)?,
        "profile_create",
    )
    .await?;
    if let Some(previous) = approval
        && grant(&mut tx, owner, connection).await? != previous
    {
        return Err(auth::denied());
    }
    if directory_revision(&mut tx, owner).await? != request.expected_revision {
        return Err(conflict(
            "Список профилей изменился. Повторите profile_list.",
        ));
    }
    sqlx::query("INSERT INTO profiles(id,owner,data) VALUES(?,?,?)")
        .bind(api::field(&profile, "id", 36)?)
        .bind(owner)
        .bind(profile.to_string())
        .execute(&mut *tx)
        .await?;
    let directory = directory_revision(&mut tx, owner).await?;
    tx.commit().await?;
    Ok(json!({"directoryRevision":directory, "profile":profile}))
}
