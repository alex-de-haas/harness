use super::*;
use auth::Actor;
use sha2::{Digest, Sha256};

pub fn fingerprint(data: &Value) -> String {
    format!("{:x}", Sha256::digest(data.to_string().as_bytes()))
}

fn reference(p: &Value) -> Value {
    json!({"appId":p["appId"],"installationId":p["installationId"],"key":p["key"],"implementationId":p["implementationId"]})
}
pub(crate) fn qualified(p: &Value, c: &Value) -> Value {
    json!({"provider":reference(p),"connection":{"id":c["id"],"revision":c["revision"]}})
}

pub(crate) async fn list(agent: &hosty_app::Agent) -> Result<Vec<Value>> {
    let mut connections = vec![];
    let mut cursor = None;
    for _ in 0..100 {
        let page = agent.connections(cursor.as_deref()).await?;
        let items = page["connections"].as_array().ok_or_else(unavailable)?;
        connections.extend(
            items
                .iter()
                .filter(|c| c["id"].is_string() && c["revision"].is_string())
                .cloned(),
        );
        let Some(next) = page["nextCursor"].as_str() else {
            return Ok(connections);
        };
        if Some(next) == cursor.as_deref() {
            return Err(unavailable());
        }
        cursor = Some(next.to_owned());
    }
    Err(unavailable())
}
pub fn unavailable() -> Problem {
    Problem(
        StatusCode::BAD_GATEWAY,
        "Не удалось получить данные поставщика",
    )
}
fn provider_name(provider: &Value) -> &str {
    provider["displayName"]
        .as_str()
        .or_else(|| provider["appId"].as_str())
        .unwrap_or("Провайдер")
}
fn unavailable_row(provider: &Value, name: &str, reason: &str) -> Vec<Value> {
    vec![json!({
        "id":fingerprint(&reference(provider)), "appId":provider["appId"],
        "provider":provider_name(provider), "name":name,
        "ready":false, "models":[], "reason":reason
    })]
}
pub(crate) async fn models(agent: &hosty_app::Agent, connection: &Value) -> Result<Vec<Value>> {
    if connection["ready"] != true {
        return Ok(vec![]);
    }
    let catalog = agent
        .models(connection["id"].as_str().ok_or_else(unavailable)?)
        .await?;
    let mut models = vec![];
    for model in catalog["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["unavailableReason"].is_null() && m["id"].is_string())
    {
        let efforts: Vec<_> = model["reasoningEfforts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let label = model["name"]
            .as_str()
            .unwrap_or_else(|| model["id"].as_str().unwrap());
        models.push(json!({"id":model["id"],"name":label,"efforts":efforts,"defaultEffort":model["defaultReasoningEffort"]}));
    }
    models.sort_by_key(|m| m["id"] != catalog["defaultModel"]);
    Ok(models)
}

async fn options(app: App, actor: Actor, provider: Value) -> Vec<Value> {
    let name = provider_name(&provider);
    let unavailable = || unavailable_row(&provider, name, "Провайдер недоступен");
    if provider["available"] != true {
        return unavailable();
    }
    let Ok(agent) = app.core.agent(&actor.token, &provider) else {
        return unavailable();
    };
    let Ok(connections) = list(&agent).await else {
        return unavailable();
    };
    if connections.is_empty() {
        return unavailable_row(
            &provider,
            "Нет подключений",
            "Добавьте подключение в настройках провайдера",
        );
    }
    let mut out = vec![];
    for c in connections {
        let models = models(&agent, &c).await.unwrap_or_default();
        let mut item = json!({"id":fingerprint(&qualified(&provider,&c)),"appId":provider["appId"],"provider":name,"name":c["name"],
            "ready":!models.is_empty(),"models":models});
        if models.is_empty() {
            item["reason"] = json!(c["reason"].as_str().unwrap_or("Нет доступных моделей"))
        }
        out.push(item);
    }
    out
}
pub async fn catalog(app: &App, actor: Actor) -> Reply {
    let mut tasks = tokio::task::JoinSet::new();
    for p in app.core.providers(&actor.token).await? {
        let (app, actor) = (app.clone(), actor.clone());
        tasks.spawn(async move {
            match tokio::time::timeout(Duration::from_secs(10), options(app, actor, p.clone()))
                .await
            {
                Ok(items) => items,
                Err(_) => unavailable_row(&p, "Нет ответа", "Истекло время ожидания провайдера"),
            }
        });
    }
    let mut rows = vec![];
    while let Some(task) = tasks.join_next().await {
        rows.extend(task.map_err(|_| unavailable())?);
    }
    rows.sort_by(|a, b| {
        (a["provider"].as_str(), a["name"].as_str())
            .cmp(&(b["provider"].as_str(), b["name"].as_str()))
    });
    Ok(Json(json!({"connections":rows})))
}
pub async fn resolve(app: &App, actor: &Actor, selection: &Value) -> Result<Value> {
    let mut had_failure = false;
    for p in app.core.providers(&actor.token).await? {
        if p["available"] != true {
            continue;
        }
        let agent = app.core.agent(&actor.token, &p)?;
        let Ok(connections) = list(&agent).await else {
            had_failure = true;
            continue;
        };
        for c in connections {
            let target = qualified(&p, &c);
            if fingerprint(&target) != selection["connectionId"] {
                continue;
            }
            if c["ready"] != true {
                return Err(conflict("Подключение недоступно"));
            }
            let catalog = agent.models(c["id"].as_str().unwrap()).await?;
            let model = catalog["models"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|m| m["id"] == selection["model"] && m["unavailableReason"].is_null())
                .ok_or_else(|| conflict("Выбранная модель недоступна"))?;
            if !selection["effort"].is_null()
                && !model["reasoningEfforts"]
                    .as_array()
                    .is_some_and(|e| e.contains(&selection["effort"]))
            {
                return Err(conflict(
                    "Модель не поддерживает выбранный уровень рассуждений",
                ));
            }
            return Ok(target);
        }
    }
    if had_failure {
        Err(unavailable())
    } else {
        Err(conflict(
            "Подключение исчезло или изменилось. Выберите его заново.",
        ))
    }
}

#[test]
fn unavailable_providers_keep_their_app_identity_when_names_collide() {
    let rows = ["hosty.codex-provider", "haas.codex-provider"].map(|app_id| {
        let provider = json!({"appId":app_id, "displayName":"Codex Provider",
            "key":"default", "installationId":"installation"});
        let row = unavailable_row(&provider, "Нет ответа", "Недоступно").remove(0);
        assert_eq!(row["appId"], app_id);
        assert_eq!(row["provider"], "Codex Provider");
        assert_eq!(row["ready"], false);
        row
    });
    assert_ne!(rows[0]["id"], rows[1]["id"]);
}
