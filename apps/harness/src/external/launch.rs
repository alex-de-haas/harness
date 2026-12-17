//! Core binds an external start to one authenticated user and one opening UUID.
//! Selecting a profile never grants direct access to its underlying connection.
use super::*;
use crate::{delegation, providers};
use futures_util::{StreamExt, stream};
use std::collections::HashSet;
use std::time::Duration;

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
            let profiles = profiles(app, caller).await?;
            Ok(if op == "profiles.list" {
                json!({"profiles":profiles})
            } else {
                json!({"profiles":profiles,"connections":[]})
            })
        }
        "sessions.start" => {
            let opening = Opening::parse(&caller.user, &caller.actor, input)?;
            caller.revalidate(app).await?;
            opening
                .enqueue(&app.db, grants::retain(app, caller, &opening.id))
                .await?;
            app.wake.notify_one();
            let reference = json!({"provider":caller.provider, "id":opening.id});
            Ok(json!({"conversation":reference,"run":reference}))
        }
        _ => Err(invalid()),
    }
}

// Discovery grants allow connections.list but not model inspection. Check the
// installation and connection revision here. The worker also validates the
// model, effort and profile revision before contacting the chosen executor.
async fn ready_bindings(app: &App, token: &str) -> Result<HashSet<String>> {
    let directory = app
        .core
        .providers(token)
        .await
        .map_err(crate::Problem::from)?;
    let mut connections = stream::iter(directory.into_iter().filter(|p| p["available"] == true))
        .map(|provider| async move {
            let agent = app.core.agent(token, &provider).ok()?;
            let items = providers::list(&agent).await.ok()?;
            Some((provider, items))
        })
        .buffer_unordered(8);
    let mut ready = HashSet::new();
    while let Some(found) = connections.next().await {
        if let Some((provider, items)) = found {
            for item in items.iter().filter(|c| c["ready"] == true) {
                ready.insert(providers::fingerprint(&providers::qualified(
                    &provider, item,
                )));
            }
        }
    }
    Ok(ready)
}

async fn profiles(app: &App, caller: &Caller) -> Result<Vec<Value>> {
    let enabled = sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT 1 FROM profiles WHERE owner=? AND json_type(data,'$.mcpLaunch')='true')"
    ).bind(&caller.user).fetch_one(&app.db).await?;
    if !enabled {
        return Ok(vec![]);
    }
    let ready = tokio::time::timeout(Duration::from_secs(8), ready_bindings(app, &caller.token))
        .await
        .map_err(|_| unavailable())??;
    // A user could revoke a profile while the provider directory was loading.
    let rows = sqlx::query_as::<_,(String,String)>(
        "SELECT id,data FROM profiles WHERE owner=? AND json_type(data,'$.mcpLaunch')='true' ORDER BY rowid LIMIT 501"
    ).bind(&caller.user).fetch_all(&app.db).await?;
    if rows.len() > 500 {
        return Err(budget());
    }
    let mut options = Vec::new();
    for (id, raw) in rows {
        let p = crate::read_json(&raw)?;
        if p["mcpLaunch"] == true
            && p["connectionId"]
                .as_str()
                .is_some_and(|id| ready.contains(id))
        {
            options.push(json!({"id":id,"name":p["name"],"revision":delegation::revision(&raw)}));
        }
    }
    Ok(options)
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

struct Opening<'a> {
    owner: &'a str,
    id: String,
    profile: String,
    revision: i64,
    prompt: &'a str,
    fingerprint: String,
}

impl<'a> Opening<'a> {
    fn parse(owner: &'a str, actor: &Value, input: &'a Value) -> Result<Self> {
        if actor["operation"] != "sessions.start" || !input["direct"].is_null() {
            return Err(denied());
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
        let profile = uuid(&input["profileId"])?;
        let revision = input["profileRevision"]
            .as_i64()
            .filter(|r| (1..=9_007_199_254_740_991).contains(r))
            .ok_or_else(invalid)?;
        let prompt = input["prompt"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.encode_utf16().count() <= 32768)
            .ok_or_else(invalid)?;
        let fingerprint = providers::fingerprint(&json!([
            owner, principal, request, profile, revision, prompt
        ]));
        Ok(Self {
            owner,
            id,
            profile,
            revision,
            prompt,
            fingerprint,
        })
    }

    async fn enqueue(
        &self,
        db: &sqlx::SqlitePool,
        retain: impl Future<Output = Result<String>>,
    ) -> Result<()> {
        // Serialize replay checks, profile authorization and admission in one
        // write transaction. No credential or caller-supplied selection is saved.
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
        if let Some((fingerprint, live)) = sqlx::query_as::<_, (String, bool)>(
            "SELECT l.fingerprint, EXISTS(SELECT 1 FROM jobs j JOIN chats c ON c.id=j.chat
             WHERE j.id=l.job AND j.chat=l.job AND c.owner=l.owner)
             FROM external_launches l WHERE l.job=?",
        )
        .bind(&self.id)
        .fetch_optional(&mut *tx)
        .await?
        {
            if fingerprint != self.fingerprint {
                return Err(conflict());
            }
            if !live {
                return Err(missing());
            }
            tx.commit().await?;
            return Ok(());
        }
        let raw =
            sqlx::query_scalar::<_, String>("SELECT data FROM profiles WHERE owner=? AND id=?")
                .bind(self.owner)
                .bind(&self.profile)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(denied)?;
        let profile = crate::read_json(&raw)?;
        if profile["mcpLaunch"] != true {
            return Err(denied());
        }
        if self.revision != delegation::revision(&raw) {
            return Err(conflict());
        }
        let selection = json!({"profileId":self.profile,"connectionId":profile["connectionId"],
            "model":profile["model"],"effort":profile["effort"]})
        .to_string();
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
        sqlx::query("INSERT INTO external_launches(job,owner,fingerprint,profile,revision) VALUES(?,?,?,?,?)")
            .bind(&self.id).bind(self.owner).bind(&self.fingerprint).bind(&self.profile).bind(self.revision)
            .execute(&mut *tx).await?;
        // Redeem only after all local checks and inserts. Keep the writer lock
        // across this one bounded call so a concurrent profile revocation
        // cannot orphan the grant. Core's retain is idempotent on a crash or
        // lost reply before commit. Never wait for the full bridge timeout.
        let reference = tokio::time::timeout(Duration::from_secs(3), retain)
            .await
            .map_err(|_| unavailable())??;
        sqlx::query("INSERT INTO external_launch_grants(job,launch_ref) VALUES(?,?)")
            .bind(&self.id)
            .bind(reference)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}
