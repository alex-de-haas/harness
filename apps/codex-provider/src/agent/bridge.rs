//! Only Core can grant resources to a run. Native tools receive public
//! schemas and bounded results, never admission references or service tokens.
use super::*;
use sessions::Job;
use std::sync::Arc;

pub struct Bridge {
    mcp: mcp::Mcp,
    workflow: Value,
    admission: String,
    services: Vec<Value>,
}
pub struct ToolResponse {
    pub result: Value,
    pub uncertain: bool,
}
impl Bridge {
    fn contains(&self, name: &str) -> bool {
        self.services.iter().any(|v| v["name"] == name)
    }
    pub fn approval(&self, name: &str) -> bool {
        self.contains(name) && workflow::needs_approval(&self.workflow, name)
    }
    pub async fn dispatch(&self, app: &App, params: &Value, allow: bool) -> ToolResponse {
        let name = params["tool"].as_str().unwrap_or_default();
        let args = &params["arguments"];
        let result = if !allow || !args.is_object() {
            Err(DENIED)
        } else if self.contains(name) {
            workflow::call(app, &self.admission, name, args).await
        } else {
            self.mcp.call(app, name, args).await
        };
        Self::response(result, self.contains(name))
    }
    pub(super) fn response(result: Result<Value>, workflow: bool) -> ToolResponse {
        let uncertain = matches!(&result,Err(p) if p.1=="mcp_outcome_unknown" || (workflow && p.0.is_server_error()));
        let (success, text) = match result {
            Ok(v) => (v["isError"] != true, v.to_string()),
            Err(p) => (false, format!("{}: {}", p.1, p.2)),
        };
        let text = if text.len() > 1_000_000 {
            format!(
                "{}\n[output truncated]",
                &text[..text.floor_char_boundary(1_000_000)]
            )
        } else {
            text
        };
        ToolResponse {
            result: json!({"success":success,"contentItems":[{"type":"inputText","text":text}]}),
            uncertain,
        }
    }
}
async fn workspace(app: &App, admission: &str, op: &str, input: Value) -> Result<Value> {
    app.service(
        "/agent/workspace",
        &json!({"admissionRef":admission,"operation":op,"input":input}),
    )
    .await
}
pub async fn renew(app: &App, admission: &str, leases: &[Value], status: &str) -> Result<()> {
    app.service("/agent/renew", &json!({"admissionRef":admission}))
        .await?;
    for l in leases {
        let activity=workspace(app,admission,"activity",json!({"workspaceId":l["workspaceId"],"leaseId":l["leaseId"],
            "requestId":id(),"sequence":time::OffsetDateTime::now_utc().unix_timestamp_nanos()/1_000_000,"status":status})).await?;
        if activity["stopRequested"] == true {
            return Err(CONFLICT);
        }
    }
    Ok(())
}
pub async fn release(app: &App, admission: &str, generation: &Value) -> Result<()> {
    workspace(
        app,
        admission,
        "release_all",
        json!({"requestId":id(),"generation":generation,"writerScopeClosed":false}),
    )
    .await?;
    Ok(())
}
async fn instructions(app: &App, job: &Job) -> Result<Vec<String>> {
    let config = &job.session["configuration"];
    let mut parts = vec![];
    if !array(&config["skills"]).is_empty() {
        let sid = &job.session["ref"]["id"];
        let pin=app.service("/agent/skills/snapshots",&json!({"admissionRef":job.auth["admissionRef"],"configurationId":sid,"requestId":sid,"skills":config["skills"]})).await?;
        if ["id", "digest", "skills", "path"]
            .iter()
            .any(|k| pin[*k] != job.skills[*k])
        {
            return Err(CONFLICT);
        }
        let base = tokio::fs::canonicalize(string(&pin["path"])?).await?;
        let mut entries = tokio::fs::read_dir(&base).await?;
        let mut names = vec![];
        while let Some(entry) = entries.next_entry().await? {
            if entry.file_type().await?.is_dir() {
                names.push(entry.path().join("SKILL.md"));
            }
        }
        names.sort();
        if names.len() != array(&config["skills"]).len() {
            return Err(CONFLICT);
        }
        let mut bytes = 0;
        for path in names {
            let path = tokio::fs::canonicalize(path).await?;
            if !path.starts_with(&base) {
                return Err(DENIED);
            }
            bytes += tokio::fs::metadata(&path).await?.len();
            if bytes > 512 * 1024 {
                return Err(INVALID);
            }
            parts.push(tokio::fs::read_to_string(path).await?);
        }
    }
    for i in array(&config["instructions"]) {
        parts.push(string(&i["text"])?.into())
    }
    if let Some(t) = config["systemPrompt"]["text"].as_str() {
        parts.push(t.into())
    }
    for i in array(&job.input["context"]) {
        parts.push(string(&i["text"])?.into())
    }
    Ok(parts)
}
pub async fn prepare(
    app: &App,
    job: &Job,
    dir: &std::path::Path,
    leases: &mut Vec<Value>,
) -> Result<(native::Config, native::Turn, Arc<Bridge>)> {
    let admission = string(&job.auth["admissionRef"])?;
    let admitted = app
        .service(
            "/agent/admit",
            &json!({"admissionRef":admission,"generation":job.snapshot["generation"]}),
        )
        .await?;
    let conn = &job.session["configuration"]["connection"];
    let account = accounts::get(app, "agent", string(&conn["id"])?).await?;
    if conn["revision"] != account.revision {
        return Err(CONFLICT);
    }
    tokio::fs::create_dir(dir).await?;
    let mut parts = instructions(app, job).await?;
    let mut cwd = dir.to_owned();
    for r in array(&job.input["resources"]) {
        if r["kind"] != "worktree" {
            return Err(UNSUPPORTED);
        }
        let rev = string(&r["revision"])?
            .parse::<u64>()
            .map_err(|_| INVALID)?;
        let w = workspace(
            app,
            admission,
            "resolve",
            json!({"workspaceId":string(&r["id"])?,"expectedRevision":rev}),
        )
        .await?;
        if w["id"] != r["id"] {
            return Err(DENIED);
        }
        let path = tokio::fs::canonicalize(string(&w["path"])?).await?;
        let lease = json!({"workspaceId":w["id"],"leaseId":id(),"requestId":id(),"title":"Codex Provider","viewerPath":"/"});
        workspace(app, admission, "lease", lease.clone()).await?;
        if leases.is_empty() {
            cwd = path.clone()
        }
        leases.push(lease);
        parts.push(format!(
            "Authorized worktree {} at revision {rev}: {}",
            string(&r["id"])?,
            path.display()
        ));
    }
    let workflow = admitted["ceiling"]["workflow"].clone();
    let services = workflow::definitions(&workflow);
    let mcp = mcp::Mcp::load(app, admission, &job.input["mcp"]).await?;
    let mut tools = mcp.definitions();
    tools.extend(services.iter().cloned());
    let bridge = Arc::new(Bridge {
        mcp,
        workflow,
        services,
        admission: admission.into(),
    });
    let (images, files) = delivery::files(app, job, dir).await?;
    let mut text = job.input["input"]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if !files.is_empty() {
        text.push_str("\n\n");
        text.push_str(&files)
    }
    let config = native::Config {
        home: account.home,
        api_key: account.api_key,
        cwd,
        codex: app.codex.clone(),
    };
    let selected = &job.input["selection"];
    let model = match selected["model"].as_str().filter(|v| !v.is_empty()) {
        Some(model) => model.to_owned(),
        None => string(
            &native::models(native::Config {
                home: config.home.clone(),
                api_key: config.api_key.clone(),
                cwd: config.cwd.clone(),
                codex: config.codex.clone(),
            })
            .await?["defaultModel"],
        )?
        .to_owned(),
    };
    let turn = native::Turn {
        tracking: Some((app.db.clone(), string(&job.snapshot["ref"]["id"])?.into())),
        thread: job.thread.clone(),
        model,
        effort: selected["reasoningEffort"].as_str().map(str::to_owned),
        instructions: parts.join("\n\n"),
        text,
        images,
        tools,
    };
    Ok((config, turn, bridge))
}
