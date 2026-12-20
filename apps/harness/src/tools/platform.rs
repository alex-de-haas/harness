//! Core's own guidance is independent of the skills selected in a profile.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};

const INTRO: &str = "references/introduction.md";

fn missing_platform() -> Problem {
    conflict(
        "Не удалось загрузить обязательный навык hosty-platform. Проверьте версию Core и доступ Harness к навыкам.",
    )
}

async fn get(bridge: &bridge::Bridge, path: &str) -> Result<Value> {
    bridge.service(Method::GET, path, None).await.map_err(|e| {
        if e.0.is_server_error() || e.0 == StatusCode::TOO_MANY_REQUESTS {
            e
        } else {
            missing_platform()
        }
    })
}

fn platform(catalog: &Value) -> Result<&Value> {
    let mut matches = catalog["skills"]
        .as_array()
        .ok_or_else(missing_platform)?
        .iter()
        .filter(|s| s["sourceKind"] == "core" && s["name"] == "hosty-platform");
    let skill = matches.next().ok_or_else(missing_platform)?;
    if matches.next().is_some()
        || !skill["id"].as_str().is_some_and(digest)
        || !skill["coreVersion"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
        || skill["introductionPath"] != INTRO
    {
        return Err(missing_platform());
    }
    Ok(skill)
}

fn decode(skill: &Value, response: &Value, path: &str, limit: usize) -> Result<String> {
    // Reject a package switch or a Core update between catalog and content reads.
    if [
        "id",
        "name",
        "sourceKind",
        "coreVersion",
        "introductionPath",
    ]
    .iter()
    .any(|k| response["skill"][*k] != skill[*k])
        || response["path"] != path
        || !response["files"]
            .as_array()
            .is_some_and(|files| files.iter().any(|f| f == path))
    {
        return Err(missing_platform());
    }
    let encoded = response["content"]
        .as_str()
        .filter(|s| s.len() <= limit.div_ceil(3) * 4)
        .ok_or_else(missing_platform)?;
    let bytes = STANDARD.decode(encoded).map_err(|_| missing_platform())?;
    String::from_utf8(bytes)
        .ok()
        .filter(|s| s.len() <= limit && !s.trim().is_empty())
        .ok_or_else(missing_platform)
}

async fn file(bridge: &bridge::Bridge, skill: &Value, path: &str, limit: usize) -> Result<String> {
    let id = skill["id"].as_str().ok_or_else(missing_platform)?;
    let response = get(
        bridge,
        &format!("/skills/{id}/content?path={}", path.replace('/', "%2F")),
    )
    .await?;
    decode(skill, &response, path, limit)
}

fn selections(ids: &Value, platform_id: &Value) -> Result<Value> {
    let mut skills = vec![json!({"skillId":platform_id})];
    for id in ids.as_array().ok_or_else(bad)? {
        if id != platform_id {
            skills.push(json!({"skillId":id}));
        }
    }
    if skills.len() > 202 {
        return Err(conflict(
            "В профиле слишком много навыков. Оставьте до 201 дополнительного навыка.",
        ));
    }
    Ok(Value::Array(skills))
}

pub(crate) async fn validate_skills(app: &App, ids: &Value) -> Result<()> {
    let ids_list = ids.as_array().ok_or_else(bad)?;
    if ids_list.is_empty() {
        return Ok(());
    }
    let catalog = installed_skills(app).await?;
    let installed = catalog["skills"]
        .as_array()
        .ok_or_else(providers::unavailable)?;
    if !ids_list
        .iter()
        .all(|id| installed.iter().any(|s| s["id"] == *id))
    {
        return Err(conflict("Навык недоступен. Обновите список навыков."));
    }
    selections(ids, &platform(&catalog)?["id"])?;
    Ok(())
}

pub(crate) async fn configure(
    bridge: &bridge::Bridge,
    body: &mut Value,
    binding: &mut Value,
    ids: Value,
) -> Result<()> {
    let catalog = get(bridge, "/skills").await?;
    let skill = platform(&catalog)?;
    let intro = file(bridge, skill, INTRO, 8000).await?;
    body["configuration"]["instructions"] = json!([{"id":"platform","text":intro}]);
    body["configuration"]["skills"] = selections(&ids, &skill["id"])?;
    body["requiredCapabilities"] = json!(["skills.catalog"]);
    binding["platformSkillId"] = skill["id"].clone();
    // Only the user's selection participates in checking for profile edits.
    if ids != json!([]) {
        binding["skillIds"] = ids;
    }
    Ok(())
}

pub(crate) async fn legacy_context(
    bridge: &bridge::Bridge,
    session: &Value,
    context: &mut Vec<Value>,
) -> Result<()> {
    let catalog = get(bridge, "/skills").await?;
    let skill = platform(&catalog)?;
    let intro = file(bridge, skill, INTRO, 8000).await?;
    let pinned = session["configuration"]["skills"]
        .as_array()
        .is_some_and(|skills| skills.iter().any(|s| s["skillId"] == skill["id"]));
    let text = if pinned {
        intro
    } else {
        let body = file(bridge, skill, "SKILL.md", 128 * 1024).await?;
        format!("{intro}\n\n{body}")
    };
    context.insert(0, json!({"id":"platform","text":text}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ambiguous_stale_or_invalid_core_guidance() {
        let skill = json!({"id":"a".repeat(64), "name":"hosty-platform", "sourceKind":"core",
            "coreVersion":"1.0", "introductionPath":INTRO});
        assert!(platform(&json!({"skills":[]})).is_err());
        assert!(platform(&json!({"skills":[skill,skill]})).is_err());
        let mut response =
            json!({"skill":skill,"path":INTRO,"files":[INTRO],"content":STANDARD.encode("OK")});
        assert_eq!(decode(&skill, &response, INTRO, 2).unwrap(), "OK");
        assert!(decode(&skill, &response, INTRO, 1).is_err());
        assert!(decode(&skill, &response, "SKILL.md", 8000).is_err());
        response["skill"]["coreVersion"] = json!("2.0");
        assert!(decode(&skill, &response, INTRO, 8000).is_err());
        response["skill"] = skill.clone();
        for invalid in [
            "!".to_owned(),
            STANDARD.encode([0xff]),
            STANDARD.encode("  "),
        ] {
            response["content"] = json!(invalid);
            assert!(decode(&skill, &response, INTRO, 8000).is_err());
        }
    }

    #[test]
    fn platform_counts_once_towards_provider_skill_limit() {
        let ids = json!((0..202).map(|id| format!("{id:064x}")).collect::<Vec<_>>());
        assert!(selections(&ids, &json!("f".repeat(64))).is_err());
        let full = selections(&ids, &ids[201]).unwrap();
        assert_eq!(full.as_array().unwrap().len(), 202);
        assert_eq!(full[0]["skillId"], ids[201]);
    }
}
