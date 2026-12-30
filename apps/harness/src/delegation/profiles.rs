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
    // Launch alone allows discovery, never access to instructions or skills.
    let rows = sqlx::query_as::<_, (String, String)>(
        "SELECT id,data FROM profiles WHERE owner=?
         AND (json_type(data,'$.mcpLaunch')='true' OR json_type(data,'$.mcpEdit')='true')
         AND (? IS NULL OR id=?) ORDER BY rowid LIMIT 501",
    )
    .bind(owner)
    .bind(selected)
    .bind(selected)
    .fetch_all(&mut *tx)
    .await?;
    let mut profiles = Vec::new();
    for (id, raw) in rows.iter().take(500) {
        let p = read_json(raw)?;
        if selected.is_some() && p["mcpEdit"] == true {
            profiles.push(detail(&mut tx, owner, &p, raw).await?);
        } else {
            profiles.push(json!({"id":id,"name":p["name"],"model":p["model"],
                "revision":revision(raw),"editable":p["mcpEdit"] == true}));
        }
    }
    tx.commit().await?;
    if selected.is_some() {
        let profile = profiles.pop().ok_or_else(missing)?;
        return Ok(json!({"directoryRevision":directory,"profile":profile}));
    }
    Ok(json!({"directoryRevision":directory,"profiles":profiles,"truncated":rows.len()>500}))
}

async fn detail(db: &mut SqliteConnection, owner: &str, p: &Value, raw: &str) -> Result<Value> {
    // A profile grant does not grant discovery of the underlying account.
    let connection = api::field(p, "connectionId", 128)?;
    let direct = grant(db, owner, connection).await?;
    Ok(json!({
        "id":p["id"], "name":p["name"], "revision":revision(raw), "editable":true,
        "description":p["description"].as_str().unwrap_or_default(),
        "instructions":p["instructions"], "skillIds":tools::skill_ids(p)?,
        "connectionId":direct.map(|_| connection), "model":p["model"],
        "reasoningEffort":p["effort"], "mcpLaunch":p["mcpLaunch"] == true
    }))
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

// The signed envelope also includes agent identity. Both input types are closed
// so the caller cannot supply consent, ownership or future UI-only settings.
#[derive(Deserialize)]
#[serde(tag = "action", content = "input")]
enum Save {
    #[serde(rename = "profile-create")]
    Create(Create),
    #[serde(rename = "profile-edit")]
    Edit(Edit),
}

impl Save {
    fn selects_provider(&self) -> bool {
        match self {
            Self::Create(_) => true,
            Self::Edit(edit) => ["connectionId", "model", "reasoningEffort"]
                .iter()
                .any(|key| edit.changes.contains_key(*key)),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Create {
    expected_revision: i64,
    profile: Draft,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Edit {
    profile_id: String,
    expected_revision: i64,
    changes: serde_json::Map<String, Value>,
}

impl Edit {
    async fn apply(self, app: &App, owner: &str) -> Result<Value> {
        if self.changes.is_empty() || Uuid::parse_str(&self.profile_id).is_err() {
            return Err(bad());
        }
        for (key, value) in &self.changes {
            let valid = match key.as_str() {
                "name" => value
                    .as_str()
                    .is_some_and(|s| s.encode_utf16().count() <= 100),
                "instructions" => value
                    .as_str()
                    .is_some_and(|s| s.encode_utf16().count() <= 8000),
                "model" => value
                    .as_str()
                    .is_some_and(|s| s.encode_utf16().count() <= 256),
                "description" | "connectionId" | "reasoningEffort" | "skillIds" => true,
                _ => false,
            };
            if !valid {
                return Err(bad());
            }
        }
        let mut tx = app.db.begin().await?;
        check_revision(&mut tx, owner, self.expected_revision).await?;
        let raw: String = sqlx::query_scalar(
            "SELECT data FROM profiles WHERE owner=? AND id=? AND json_type(data,'$.mcpEdit')='true'",
        )
        .bind(owner)
        .bind(&self.profile_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(missing)?;
        tx.commit().await?;
        let original = read_json(&raw)?;
        let mut profile = original.clone();
        for (key, value) in self.changes {
            let field = if key == "reasoningEffort" {
                "effort"
            } else {
                &key
            };
            profile[field] = value;
        }
        let mut profile = api::profile(profile, &self.profile_id)?;
        // Launch consent covers the configuration reviewed by the owner.
        if profile != original {
            profile["mcpLaunch"] = json!(false);
        }
        Ok(profile)
    }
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

async fn grant(db: &mut SqliteConnection, owner: &str, connection: &str) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT revision FROM external_connection_access WHERE owner=? AND connection_id=?",
    )
    .bind(owner)
    .bind(connection)
    .fetch_optional(db)
    .await?)
}

async fn check_revision(db: &mut SqliteConnection, owner: &str, expected: i64) -> Result<()> {
    if expected < 0 {
        return Err(bad());
    }
    if directory_revision(db, owner).await? != expected {
        return Err(conflict(
            "Список профилей изменился. Повторите profile_list.",
        ));
    }
    Ok(())
}

pub(super) async fn save(app: &App, actor: &Actor, job: &str, body: &Value) -> Result<Value> {
    let request: Save = serde_json::from_value(body.clone()).map_err(|_| bad())?;
    let owner = &actor.user;
    let raw: String = sqlx::query_scalar("SELECT selection FROM jobs WHERE id=?")
        .bind(job)
        .fetch_one(&app.db)
        .await?;
    let current = read_json(&raw)?;
    let creating = matches!(request, Save::Create(_));
    let selects_provider = request.selects_provider();
    let (expected, profile) = match request {
        Save::Create(create) => (create.expected_revision, create.profile.build(&current)?),
        Save::Edit(edit) => (edit.expected_revision, edit.apply(app, owner).await?),
    };
    let connection = api::field(&profile, "connectionId", 128)?;
    // Text and skill edits leave the saved account untouched, even when it
    // is offline or hidden. A new selection follows the same rules as creation.
    let approval = if !selects_provider || current["connectionId"] == connection {
        None
    } else {
        let mut db = app.db.acquire().await?;
        Some(
            grant(&mut db, owner, connection)
                .await?
                .ok_or_else(auth::denied)?,
        )
    };
    if selects_provider {
        providers::resolve(app, actor, &profile).await?;
    }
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
        if creating {
            "profile_create"
        } else {
            "profile_edit"
        },
    )
    .await?;
    if approval.is_some() && grant(&mut tx, owner, connection).await? != approval {
        return Err(auth::denied());
    }
    check_revision(&mut tx, owner, expected).await?;
    let profile_id = api::field(&profile, "id", 36)?;
    let raw = profile.to_string();
    let profile = if creating {
        sqlx::query("INSERT INTO profiles(id,owner,data) VALUES(?,?,?)")
            .bind(profile_id)
            .bind(owner)
            .bind(raw)
            .execute(&mut *tx)
            .await?;
        profile
    } else {
        let result = sqlx::query(
            "UPDATE profiles SET data=? WHERE owner=? AND id=? AND json_type(data,'$.mcpEdit')='true'",
        )
        .bind(&raw)
        .bind(owner)
        .bind(profile_id)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(missing());
        }
        detail(&mut tx, owner, &profile, &raw).await?
    };
    let directory = directory_revision(&mut tx, owner).await?;
    tx.commit().await?;
    Ok(json!({"directoryRevision":directory, "profile":profile}))
}
