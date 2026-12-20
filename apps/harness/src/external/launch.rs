//! Core binds an external start to one authenticated user and one opening UUID.
//! Selecting a profile never grants direct access to its underlying connection.
use super::*;
use crate::{delegation, providers};
use direct::Direct;
use std::time::Duration;

pub(super) mod continuation;
mod direct;
mod options;
pub(crate) use options::profile_connections;
#[cfg(test)]
mod tests;

pub(super) async fn dispatch(app: &App, caller: &Caller, op: &str, input: &Value) -> Result<Value> {
    if !same_provider(&caller.provider, &input["provider"]) {
        return Err(missing());
    }
    match op {
        "profiles.list" | "launch.options" => {
            if caller.actor["resourceIds"] != json!([]) {
                return Err(denied());
            }
            options::list(app, caller, op == "launch.options").await
        }
        "sessions.start" if input.get("continuation").is_some() => {
            continuation::start(app, caller, input).await
        }
        "sessions.start" => {
            let opening = Opening::parse(&caller.user, &caller.actor, input)?;
            opening.preflight(app, caller).await?;
            caller.revalidate(app).await?;
            opening
                .enqueue(&app.db, grants::retain(app, caller, &opening.id, None))
                .await?;
            app.wake.notify_one();
            let reference = json!({"provider":caller.provider, "id":opening.id});
            Ok(json!({"conversation":reference,"run":reference}))
        }
        _ => Err(invalid()),
    }
}

fn uuid(value: &Value) -> Result<String> {
    let text = value.as_str().ok_or_else(invalid)?;
    let id = uuid::Uuid::parse_str(text)
        .map_err(|_| invalid())?
        .to_string();
    if !id.eq_ignore_ascii_case(text) {
        return Err(invalid());
    }
    Ok(id)
}

enum Choice {
    Profile { profile: String, revision: i64 },
    Direct(Direct),
}

struct Opening<'a> {
    owner: &'a str,
    id: String,
    choice: Choice,
    prompt: &'a str,
    fingerprint: String,
}

impl<'a> Opening<'a> {
    fn parse(owner: &'a str, actor: &Value, input: &'a Value) -> Result<Self> {
        if actor["operation"] != "sessions.start" {
            return Err(denied());
        }
        if input.as_object().ok_or_else(invalid)?.keys().any(|key| {
            !matches!(
                key.as_str(),
                "provider" | "requestId" | "profileId" | "profileRevision" | "direct" | "prompt"
            )
        }) {
            return Err(invalid());
        }
        let [resource] = actor["resourceIds"]
            .as_array()
            .ok_or_else(denied)?
            .as_slice()
        else {
            return Err(denied());
        };
        let id = uuid(resource)?;
        let principal = actor["principalId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(denied)?;
        let request = uuid(&input["requestId"])?;
        let prompt = prompt(input)?;
        let (choice, fingerprint) = if input["direct"].is_null() {
            let profile = uuid(&input["profileId"])?;
            let revision = input["profileRevision"]
                .as_i64()
                .filter(|r| (1..=9_007_199_254_740_991).contains(r))
                .ok_or_else(invalid)?;
            // Preserve pre-upgrade receipts exactly.
            let fingerprint = providers::fingerprint(&json!([
                owner, principal, request, profile, revision, prompt
            ]));
            (Choice::Profile { profile, revision }, fingerprint)
        } else {
            if input.get("profileId").is_some() || input.get("profileRevision").is_some() {
                return Err(invalid());
            }
            let direct = Direct::parse(&input["direct"])?;
            let fingerprint = providers::fingerprint(&json!([
                owner, principal, request, "direct", direct, prompt
            ]));
            (Choice::Direct(direct), fingerprint)
        };
        Ok(Self {
            owner,
            id,
            choice,
            prompt,
            fingerprint,
        })
    }

    async fn preflight(&self, app: &App, caller: &Caller) -> Result<()> {
        let Choice::Direct(direct) = &self.choice else {
            return Ok(());
        };
        let mut tx = app.db.begin().await?;
        if replay(&mut tx, &self.id, &self.id, &self.fingerprint).await? {
            return Ok(());
        }
        // Never consult providers for a connection without the owner's opt-in.
        direct.check(&mut tx, self.owner).await?;
        tx.commit().await?;
        direct.validate(app, caller).await
    }

    async fn selection(&self, db: &mut sqlx::SqliteConnection) -> Result<Value> {
        match &self.choice {
            Choice::Direct(direct) => {
                direct.check(db, self.owner).await?;
                Ok(direct.selection())
            }
            Choice::Profile { profile, revision } => {
                let raw = sqlx::query_scalar::<_, String>(
                    "SELECT data FROM profiles WHERE owner=? AND id=?",
                )
                .bind(self.owner)
                .bind(profile)
                .fetch_optional(db)
                .await?
                .ok_or_else(denied)?;
                let data = crate::read_json(&raw)?;
                if data["mcpLaunch"] != true {
                    return Err(denied());
                }
                if *revision != delegation::revision(&raw) {
                    return Err(conflict());
                }
                Ok(
                    json!({"profileId":profile,"connectionId":data["connectionId"],
                    "model":data["model"],"effort":data["effort"]}),
                )
            }
        }
    }

    async fn enqueue(
        &self,
        db: &sqlx::SqlitePool,
        retain: impl Future<Output = Result<String>>,
    ) -> Result<()> {
        // Repeat receipt and consent checks under the writer lock. Grants may
        // change while the provider directory and models are being fetched.
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
        if replay(&mut tx, &self.id, &self.id, &self.fingerprint).await? {
            tx.commit().await?;
            return Ok(());
        }
        let selection = self.selection(&mut tx).await?.to_string();
        let title: String = self
            .prompt
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(72)
            .collect();
        sqlx::query("INSERT INTO chats(id,owner,title,selection,updated) VALUES(?,?,?,?,?)")
            .bind(&self.id)
            .bind(self.owner)
            .bind(title)
            .bind(&selection)
            .bind(crate::now())
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO jobs(id,chat,selection,text,context,state,reason)
            VALUES(?,?,?,?,'none','queued','Ожидает запуска')",
        )
        .bind(&self.id)
        .bind(&self.id)
        .bind(selection)
        .bind(self.prompt)
        .execute(&mut *tx)
        .await?;
        // Legacy receipts require a non-null profile and integer revision.
        // Direct openings keep their opaque revision in the companion table.
        let (profile, revision) = match &self.choice {
            Choice::Profile { profile, revision } => (profile.as_str(), *revision),
            Choice::Direct(_) => ("", 0),
        };
        sqlx::query("INSERT INTO external_launches(job,owner,fingerprint,profile,revision) VALUES(?,?,?,?,?)")
            .bind(&self.id).bind(self.owner).bind(&self.fingerprint).bind(profile).bind(revision)
            .execute(&mut *tx).await?;
        if let Choice::Direct(direct) = &self.choice {
            direct.record(&mut tx, &self.id).await?;
        }
        retain_grant(&mut tx, &self.id, retain).await?;
        tx.commit().await?;
        Ok(())
    }
}

fn prompt(input: &Value) -> Result<&str> {
    input["prompt"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.encode_utf16().count() <= 32768)
        .ok_or_else(invalid)
}

async fn replay(
    db: &mut sqlx::SqliteConnection,
    id: &str,
    chat: &str,
    expected: &str,
) -> Result<bool> {
    if let Some((fingerprint, live)) = sqlx::query_as::<_, (String, bool)>(
        "SELECT l.fingerprint, EXISTS(SELECT 1 FROM jobs j JOIN chats c ON c.id=j.chat
             WHERE j.id=l.job AND j.chat=? AND c.owner=l.owner)
             FROM external_launches l WHERE l.job=?",
    )
    .bind(chat)
    .bind(id)
    .fetch_optional(db)
    .await?
    {
        if fingerprint != expected {
            return Err(conflict());
        }
        if !live {
            return Err(missing());
        }
        return Ok(true);
    }
    Ok(false)
}

async fn retain_grant(
    db: &mut sqlx::SqliteConnection,
    id: &str,
    retain: impl Future<Output = Result<String>>,
) -> Result<()> {
    // Redeem only after all local checks and inserts. Keep the writer lock
    // across this one bounded call so a concurrent profile revocation
    // cannot orphan the grant. Core's retain is idempotent on a crash or
    // lost reply before commit. Never wait for the full bridge timeout.
    let reference = tokio::time::timeout(Duration::from_secs(3), retain)
        .await
        .map_err(|_| unavailable())??;
    sqlx::query("INSERT INTO external_launch_grants(job,launch_ref) VALUES(?,?)")
        .bind(id)
        .bind(reference)
        .execute(db)
        .await?;

    Ok(())
}
