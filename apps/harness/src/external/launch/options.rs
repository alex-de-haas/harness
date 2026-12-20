use super::*;
use futures_util::{StreamExt, stream};
use std::collections::{HashMap, HashSet};

type Access = HashMap<String, String>;

async fn access(app: &App, owner: &str) -> Result<Access> {
    let rows = sqlx::query_as::<_, (String, String)>(
        "SELECT connection_id,revision FROM external_connection_access WHERE owner=? LIMIT 501",
    )
    .bind(owner)
    .fetch_all(&app.db)
    .await?;
    if rows.len() > 500 {
        return Err(budget());
    }
    Ok(rows.into_iter().collect())
}

// Profiles need only a ready binding. Do not query models under profiles.list,
// or even under launch.options for a connection without explicit consent.
async fn discover(
    app: &App,
    token: &str,
    allowed: &Access,
) -> Result<(HashSet<String>, Vec<Value>)> {
    let directory = app
        .core
        .providers(token)
        .await
        .map_err(crate::Problem::from)?;
    let mut connections = stream::iter(directory.into_iter().filter(|p| p["available"] == true))
        .map(|provider| async move {
            let agent = app.core.agent(token, &provider).ok()?;
            let items = providers::list(&agent).await.ok()?;
            let mut rows = Vec::new();
            for item in items.iter().filter(|c| c["ready"] == true) {
                let target = providers::qualified(&provider, item);
                let id = providers::fingerprint(&target);
                let Some(revision) = allowed.get(&id) else {
                    rows.push((id, None));
                    continue;
                };
                let models = providers::models(&agent, item).await.unwrap_or_default();
                if models.is_empty() {
                    rows.push((id, None));
                    continue;
                }
                let mut reference = target["provider"].clone();
                if reference["implementationId"].is_null() {
                    reference.as_object_mut()?.remove("implementationId");
                }
                let name = provider["displayName"].as_str().or_else(|| provider["appId"].as_str());
                let option = json!({"provider":reference,"providerName":name,
                    "connectionId":id,"bindingRevision":revision,"name":item["name"],"models":models});
                rows.push((id, Some(option)));
            }
            Some(rows)
        })
        .buffer_unordered(8);
    let mut ready = HashSet::new();
    let mut options = vec![];
    while let Some(found) = connections.next().await {
        for (id, option) in found.into_iter().flatten() {
            if ready.insert(id)
                && let Some(value) = option
            {
                options.push(value);
            }
        }
    }
    options.sort_by(|a, b| {
        (
            a["providerName"].as_str(),
            a["name"].as_str(),
            a["connectionId"].as_str(),
        )
            .cmp(&(
                b["providerName"].as_str(),
                b["name"].as_str(),
                b["connectionId"].as_str(),
            ))
    });
    Ok((ready, options))
}

pub(crate) async fn profile_connections(
    app: &App,
    actor: &crate::auth::Actor,
) -> crate::Result<Vec<Value>> {
    let result = async {
        let allowed = access(app, &actor.user).await?;
        if allowed.is_empty() {
            return Ok(Vec::new());
        }
        let (_, options) = current(app, &actor.user, &actor.token, &allowed).await?;
        Ok(options)
    }
    .await;
    result.map_err(|fault: Fault| crate::Problem(fault.0, fault.2))
}

async fn current(
    app: &App,
    owner: &str,
    token: &str,
    allowed: &Access,
) -> Result<(HashSet<String>, Vec<Value>)> {
    let (ready, mut connections) =
        tokio::time::timeout(Duration::from_secs(8), discover(app, token, allowed))
            .await
            .map_err(|_| unavailable())??;
    // A user could revoke either grant while discovery was in flight.
    if !connections.is_empty() {
        let current = access(app, owner).await?;
        connections.retain(|c| {
            c["connectionId"]
                .as_str()
                .and_then(|id| current.get(id))
                .is_some_and(|revision| c["bindingRevision"] == *revision)
        });
    }
    Ok((ready, connections))
}

pub(super) async fn list(app: &App, caller: &Caller, direct: bool) -> Result<Value> {
    let allowed = if direct {
        access(app, &caller.user).await?
    } else {
        Access::new()
    };
    let enabled = sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT 1 FROM profiles WHERE owner=? AND json_type(data,'$.mcpLaunch')='true')"
    ).bind(&caller.user).fetch_one(&app.db).await?;
    let (ready, connections) = if enabled || !allowed.is_empty() {
        current(app, &caller.user, &caller.token, &allowed).await?
    } else {
        Default::default()
    };
    let rows = sqlx::query_as::<_,(String,String)>(
        "SELECT id,data FROM profiles WHERE owner=? AND json_type(data,'$.mcpLaunch')='true' ORDER BY rowid LIMIT 501"
    ).bind(&caller.user).fetch_all(&app.db).await?;
    if rows.len() > 500 {
        return Err(budget());
    }
    let mut profiles = Vec::new();
    for (id, raw) in rows {
        let p = crate::read_json(&raw)?;
        if p["mcpLaunch"] == true
            && p["connectionId"]
                .as_str()
                .is_some_and(|id| ready.contains(id))
        {
            profiles.push(json!({"id":id,"name":p["name"],"revision":delegation::revision(&raw)}));
        }
    }
    Ok(if direct {
        json!({"profiles":profiles,"connections":connections})
    } else {
        json!({"profiles":profiles})
    })
}
