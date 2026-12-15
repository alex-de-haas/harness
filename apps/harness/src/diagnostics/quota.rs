//! Connection usage is optional. Read it independently of the timeline and
//! only for the current owner's exact, still-advertised connection revision.
use super::*;
use providers::unavailable;
use reqwest::Method;
use sha2::{Digest, Sha256};

#[derive(serde::Deserialize)]
pub(super) struct Selection {
    selection: Option<String>,
}

pub(super) async fn usage(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Param(id): Param<String>,
    Query(request): Query<Selection>,
) -> Reply {
    let (binding, selection): (Option<String>, String) =
        sqlx::query_as("SELECT binding,selection FROM chats WHERE owner=? AND id=?")
            .bind(&actor.user)
            .bind(&id)
            .fetch_one(&app.db)
            .await?;
    if let Some(chosen) = request.selection.filter(|s| !s.is_empty())
        && read_json(&selection)?["connectionId"] != chosen
    {
        return Ok(Json(json!({"rows":[]})));
    }
    let Some(binding) = binding else {
        return Ok(Json(json!({"rows":[]})));
    };
    let value = read_json(&binding)?;
    let limits = tokio::time::timeout(Duration::from_secs(12), read(&app, &actor, &value)).await;
    // Keep an unavailable provider distinct from the caller losing app access.
    Ok(Json(match limits {
        Ok(Ok(value)) => value,
        _ => json!({"rows":[],"unavailable":true}),
    }))
}

async fn read(app: &App, actor: &Actor, binding: &Value) -> Result<Value> {
    let provider = inputs::provider_ref(&binding["provider"])?;
    let c = &binding["connection"];
    let key = c["id"]
        .as_str()
        .filter(|v| {
            (1..=256).contains(&v.len())
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        })
        .ok_or_else(unavailable)?;
    let agent = app.core.agent(&actor.token, &provider)?;
    let mut cursor = None;
    let mut found = false;
    for _ in 0..100 {
        let page = agent.connections(cursor.as_deref()).await?;
        if let Some(connection) = page["connections"]
            .as_array()
            .and_then(|all| all.iter().find(|r| r["id"] == key))
        {
            if connection["ready"] != true
                || !connection["revision"].is_string()
                || connection["revision"] != c["revision"]
            {
                return Err(unavailable());
            }
            // Current providers already include capabilities in the connection
            // directory. Only ask separately when the optional list is absent.
            let advertised;
            let caps = if connection["capabilities"].is_array() {
                connection
            } else {
                advertised = agent.capabilities().await?;
                &advertised
            };
            if !caps["capabilities"]
                .as_array()
                .is_some_and(|items| items.iter().any(|v| v == "connections.usage"))
            {
                return Ok(json!({"rows":[]}));
            }
            found = true;
            break;
        }
        let Some(next) = page["nextCursor"].as_str() else {
            break;
        };
        if cursor.as_deref() == Some(next) {
            break;
        }
        cursor = Some(next.to_owned());
    }
    if !found {
        return Err(unavailable());
    }
    // The Rust SDK does not yet expose connections.usage. As with attachment
    // uploads, Core authorizes the exact path and digest, not a browser URL.
    let path = format!("/connections/{key}/usage");
    let request = json!({
        "provider":provider,
        "path":path,
        "method":"GET",
        "bodyHash":format!("{:x}",Sha256::digest([])),
        "operation":"connections.usage"
    });
    let auth = app
        .bridge
        .call(
            &actor.token,
            Method::POST,
            "/agent/authorize",
            Some(&request),
        )
        .await?;
    if inputs::provider_ref(&auth["provider"])? != provider {
        return Err(unavailable());
    }
    let url = inputs::endpoint(auth["baseUrl"].as_str().ok_or_else(unavailable)?, &path)?;
    let response = app
        .bridge
        .http
        .get(url)
        .timeout(Duration::from_secs(8))
        .bearer_auth(auth["token"].as_str().ok_or_else(unavailable)?)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| unavailable())?;
    let payload: Value = serde_json::from_slice(&inputs::bounded(response, 512 * 1024).await?)
        .map_err(|_| unavailable())?;
    Ok(summary(&payload))
}

fn summary(payload: &Value) -> Value {
    if payload["available"] != true || payload["data"]["invalidated"] == true {
        return json!({"rows":[]});
    }
    let data = &payload["data"];
    let rows: Vec<_> = data["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            if row["active"] == false || row["enabled"] == false || row["unlimited"] == true {
                return None;
            }
            let remaining = row["remaining"].as_f64().filter(|n| *n >= 0.)?;
            let label = row["label"].as_str()?;
            let unit = match row["unit"].as_str()? {
                "percent" if remaining <= 100. => "%",
                "credits" => "кред.",
                "tokens" => "ток.",
                "requests" => "запр.",
                _ => return None,
            };
            Some(json!({
                "label":label.chars().take(160).collect::<String>(),
                "remaining":remaining, "unit":unit, "reset":row["resetsAt"].as_str()
            }))
        })
        .take(40)
        .collect();
    json!({"rows":rows,"stale":data["stale"]==true,"observedAt":data["observedAt"].as_str()})
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn connection_usage_is_allowlisted_and_zero_is_not_missing() {
        let projected = summary(&json!({"available":true,"data":{"stale":true,"rows":[
            {"label":"5 h","remaining":0,"unit":"percent","internal":"private"},
            {"label":"missing","unit":"percent"},
            {"label":"unknown","remaining":99,"unit":"private"}
        ]}}));
        assert_eq!(projected["rows"].as_array().unwrap().len(), 1);
        assert_eq!(projected["rows"][0]["remaining"].as_f64(), Some(0.));
        assert_eq!(projected["stale"], true);
        assert!(!projected.to_string().contains("private"));
    }
}
