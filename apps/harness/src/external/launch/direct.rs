//! A direct grant is bound to an installed provider, connection revision and
//! one opt-in by the owner. It never inherits access from a saved profile.
use super::*;

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Provider {
    app_id: String,
    installation_id: String,
    key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    implementation_id: Option<String>,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Direct {
    provider: Provider,
    connection_id: String,
    binding_revision: String,
    model: String,
    effort: Option<String>,
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f'))
}

fn label(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max && !s.contains(char::is_control)
}

impl Direct {
    pub(super) fn parse(value: &Value) -> Result<Self> {
        if !value.is_object() || !value["provider"].is_object() {
            return Err(invalid());
        }
        let d: Self = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
        let p = &d.provider;
        if !label(&p.app_id, 512)
            || !label(&p.installation_id, 512)
            || !label(&p.key, 512)
            || p.implementation_id
                .as_ref()
                .is_some_and(|id| !label(id, 512))
            || !digest(&d.connection_id)
            || !digest(&d.binding_revision)
            || !label(&d.model, 512)
            || d.effort.as_ref().is_some_and(|e| !label(e, 128))
        {
            return Err(invalid());
        }
        Ok(d)
    }

    pub(super) fn selection(&self) -> Value {
        json!({"profileId":null,"connectionId":self.connection_id,"model":self.model,"effort":self.effort})
    }

    pub(super) async fn check(&self, db: &mut sqlx::SqliteConnection, owner: &str) -> Result<()> {
        let approved = sqlx::query_scalar::<_, String>(
            "SELECT revision FROM external_connection_access WHERE owner=? AND connection_id=?",
        )
        .bind(owner)
        .bind(&self.connection_id)
        .fetch_optional(db)
        .await?
        .ok_or_else(denied)?;
        if approved != self.binding_revision {
            return Err(conflict());
        }
        Ok(())
    }

    pub(super) async fn validate(&self, app: &App, caller: &Caller) -> Result<()> {
        // The normal resolver checks readiness, the qualified fingerprint
        // (including provider and connection revision), model and effort.
        let actor = crate::auth::Actor {
            user: caller.user.clone(),
            token: caller.token.clone(),
        };
        let selection = self.selection();
        let target = tokio::time::timeout(
            Duration::from_secs(8),
            providers::resolve(app, &actor, &selection),
        )
        .await
        .map_err(|_| unavailable())??;
        if !same_provider(&target["provider"], &json!(self.provider)) {
            return Err(conflict());
        }
        Ok(())
    }

    pub(super) async fn record(&self, db: &mut sqlx::SqliteConnection, job: &str) -> Result<()> {
        sqlx::query("INSERT INTO external_direct_launches(job,connection_id,binding_revision) VALUES(?,?,?)")
            .bind(job)
            .bind(&self.connection_id)
            .bind(&self.binding_revision)
            .execute(db)
            .await?;
        Ok(())
    }
}
