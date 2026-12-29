//! The Rust SDK currently has no parameter for Agent v2 conversation workflow
//! admission. Keep the extension local to runs that actually use a workflow.
//! The run body (including the digest used to fence a stop) stays SDK-compatible.
use super::*;
use reqwest::Url;

pub(crate) struct StartError(Problem, &'static str);

impl StartError {
    pub fn status(&self) -> Option<u16> {
        Some(self.0.0.as_u16())
    }
    pub fn code(&self) -> &str {
        self.1
    }
}
impl From<StartError> for Problem {
    fn from(error: StartError) -> Problem {
        error.0
    }
}
impl From<Problem> for StartError {
    fn from(problem: Problem) -> Self {
        if matches!(
            problem,
            Problem(
                StatusCode::CONFLICT,
                REVOKED | CONNECTION_REVOKED | CONTINUATION_REVOKED
            )
        ) {
            Self(problem, "assignment_revoked")
        } else {
            Self(problem, "")
        }
    }
}
fn busy(code: &str) -> &'static str {
    match code {
        "provider_busy" => "provider_busy",
        "session_busy" => "session_busy",
        _ => "",
    }
}

pub(crate) async fn prepare(
    app: &App,
    actor: &Actor,
    chat: &str,
    job: &str,
    capabilities: &Value,
    command: &mut Value,
) -> Result<()> {
    // A restart before the immutable command is persisted may leave a
    // previously prepared workflow. Discard it before evaluating current policy.
    sqlx::query("DELETE FROM workflow_admissions WHERE job=?")
        .bind(job)
        .execute(&app.db)
        .await?;
    let Some(installation) = installation() else {
        return Ok(());
    };
    let Some(mut workflow) =
        tools::workflow_policy(&app.db, &actor.user, &installation, Some(capabilities)).await?
    else {
        return Ok(());
    };
    let child: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM delegated_chats WHERE child=?)")
            .bind(chat)
            .fetch_one(&app.db)
            .await?;
    if child {
        return Ok(());
    }
    workflow["executor"] = json!({"appId":APP_ID,"installationId":installation,"key":"default"});
    // Core's stable assistant session for a shared worktree is the area.
    // The signed provider run still identifies one specific parent chat.
    let area: Option<String> = sqlx::query_scalar("SELECT area FROM area_chats WHERE chat=?")
        .bind(chat)
        .fetch_optional(&app.db)
        .await?;
    workflow["sessionId"] = json!(area.as_deref().unwrap_or(chat));
    if command["context"].is_null() {
        command["context"] = json!([]);
    }
    let context = command["context"].as_array_mut().ok_or_else(bad)?;
    let rules = &workflow["policy"]["tools"];
    if ["subagent_profiles", "subagent_spawn", "subagent_status"]
        .iter()
        .any(|name| rules.get(name).is_some())
    {
        context.push(json!({
            "id":"delegation",
            "text": "Use available subagent_* workflow tools only for requested delegation to a separate Harness chat. Use an approved profile and its current revision. Supply a fresh request UUID per assignment and reuse it for exact retries. Only your explicit prompt and the shared workspace are passed on. Inspect results with subagent_status. If a child is waiting for capacity, end this turn to free a slot."
        }));
    }
    if rules.get("profile_create").is_some() || rules.get("profile_edit").is_some() {
        context.push(json!({
            "id":"profile-management",
            "text":"Only create or edit a saved profile when the operator asks. Use profile_list.directoryRevision as expectedRevision, profile_options for approved connections and models, and skill_list for installed skill IDs. On creation omit connectionId and model to reuse this turn's selection. New profiles are private. Before profile_edit, read profile_list with profileId and check editable. Send only requested fields in changes. Use reasoningEffort for effort. Only the owner can allow editing or launch in Harness settings. Changing a profile disables MCP launch until the owner reapproves it. After a conflict or uncertain save, check the stored profile before retrying."
        }));
    }
    sqlx::query("INSERT INTO workflow_admissions(job,workflow) VALUES(?,?)")
        .bind(job)
        .bind(workflow.to_string())
        .execute(&app.db)
        .await?;
    Ok(())
}

pub(crate) async fn start_run(
    app: &App,
    actor: &Actor,
    binding: &Value,
    agent: &hosty_app::Agent,
    sid: &str,
    job: &str,
    command: &Value,
) -> std::result::Result<Value, StartError> {
    check_assignment(&app.db, job).await?;
    let saved: Option<(String, String, String)> = sqlx::query_as(
        "SELECT COALESCE(w.workflow,'null'),c.id,c.title FROM jobs j JOIN chats c ON c.id=j.chat
         LEFT JOIN workflow_admissions w ON j.id=w.job LEFT JOIN external_launches e ON e.job=j.id
         WHERE j.id=? AND (w.job IS NOT NULL OR e.job IS NOT NULL)",
    )
    .bind(job)
    .fetch_optional(&app.db)
    .await
    .map_err(Problem::from)?;
    let Some((data, chat, title)) = saved else {
        return agent.start_run(sid, job, command).await.map_err(|e| {
            let code = busy(e.code());
            StartError(e.into(), code)
        });
    };
    let workflow = read_json(&data)?;
    let path = format!("/sessions/{sid}/runs/{job}");
    let bytes = command.to_string().into_bytes();
    if bytes.len() > LIMIT {
        return Err(Problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Слишком большой запрос для провайдера",
        )
        .into());
    }
    let title: String = title.chars().filter(|c| !c.is_control()).take(95).collect();
    let title = if title.trim().is_empty() {
        "Harness"
    } else {
        title.as_str()
    };
    let mut request = json!({
        "provider":binding["provider"], "operation":"runs.start","method":"PUT","path":path,
        "bodyHash":format!("{:x}",Sha256::digest(&bytes)), "sessionId":sid,"runId":job,
        "conversation":{"sessionId":workflow["sessionId"].as_str().unwrap_or(&chat),"viewerPath":format!("/?chat={chat}"),"title":title},
        "ceiling":{"configurationRevision":command["configurationRevision"]}
    });
    if !workflow.is_null() {
        request["ceiling"]["workflow"] = workflow.clone();
    }
    for key in ["mcp", "resources"] {
        if let Some(value) = command.get(key) {
            request["ceiling"][key] = value.clone();
        }
    }
    if let Some(resources) = command.get("resources") {
        request["resources"] = resources.clone();
    }
    let unavailable = providers::unavailable;
    for attempt in 0..=1 {
        let auth = app
            .bridge
            .call(
                &actor.token,
                Method::POST,
                "/agent/authorize",
                Some(&request),
            )
            .await?;
        if !same_provider(&auth["provider"], &binding["provider"])
            || !workflow.is_null()
                && !tools::workflow_supported(&workflow, &auth["supportedWorkflowCapabilities"])
        {
            return Err(conflict("Выбранные инструменты Harness больше недоступны").into());
        }
        // A grant can change while Core authorizes the operation. Only gate
        // new submissions (including a retry), never observation or fencing.
        check_assignment(&app.db, job).await?;
        let base = provider_url(&auth)?;
        let response = app
            .bridge
            .http
            .put(format!("{base}{path}"))
            .bearer_auth(api::field(&auth, "token", 65536)?)
            .header(
                "X-Hosty-Agent-Admission",
                api::field(&auth, "admissionRef", 4096)?,
            )
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json")
            .header(header::CACHE_CONTROL, "no-store")
            .timeout(Duration::from_secs(15))
            .body(bytes.clone())
            .send()
            .await
            .map_err(|_| unavailable())?;
        let status = response.status();
        if attempt == 0 && status == StatusCode::UNAUTHORIZED {
            continue;
        }
        let data = bridge::bounded(response, LIMIT).await?;
        let snapshot: Value = serde_json::from_slice(&data).map_err(|_| unavailable())?;
        if !status.is_success() {
            if status.is_server_error() {
                return Err(unavailable().into());
            }
            let code = snapshot["error"]["code"]
                .as_str()
                .or_else(|| snapshot["code"].as_str())
                .unwrap_or_default();
            return Err(StartError(
                Problem(status, "Провайдер отклонил запуск"),
                busy(code),
            ));
        }
        if snapshot["ref"]["id"] != job
            || snapshot["sessionId"] != sid
            || !same_provider(&snapshot["ref"]["provider"], &binding["provider"])
        {
            return Err(unavailable().into());
        }
        return Ok(snapshot);
    }
    Err(unavailable().into())
}

fn provider_url(auth: &Value) -> Result<String> {
    let bad = providers::unavailable;
    let expires = time::OffsetDateTime::parse(
        auth["expiresAt"].as_str().ok_or_else(bad)?,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|_| bad())?;
    let mut base = Url::parse(auth["baseUrl"].as_str().ok_or_else(bad)?).map_err(|_| bad())?;
    if expires <= time::OffsetDateTime::now_utc()
        || !matches!(base.scheme(), "http" | "https")
        || !base.username().is_empty()
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
    {
        return Err(bad());
    }
    if env::var("HOSTY_RUNTIME_TYPE").as_deref() == Ok("docker")
        && matches!(base.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
    {
        base.set_host(Some("host.docker.internal"))
            .map_err(|_| bad())?;
    }
    Ok(base.as_str().trim_end_matches('/').to_owned())
}
