//! Only Core can grant resources to a run. Native tools receive public
//! schemas and bounded results, never admission references or service tokens.
mod acquired;
mod heartbeat;
mod startup;
use super::*;
pub(super) use heartbeat::{StopReason, renew};
use sessions::Job;
pub(super) use startup::Startup;
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

pub struct Bridge {
    mcp: mcp::Mcp,
    workflow: Value,
    admission: String,
    services: Vec<Value>,
}
pub struct ToolResponse {
    pub result: Value,
    pub uncertain: bool,
    pub metrics: Value,
    pub leases: Vec<Value>,
}
impl Bridge {
    pub fn stop_dispatch(&self) {
        self.mcp.stop();
    }

    fn contains(&self, name: &str) -> bool {
        self.services.iter().any(|v| v["name"] == name)
    }
    pub async fn permissions(&self, app: &App, leases: &[Value], params: &Value) -> Value {
        // A newly prepared tree was not known at turn/start. Grant only the
        // exact Core-confirmed roots for this turn. Never echo other rules.
        let requested = array(&params["permissions"]["fileSystem"]["write"]);
        let selected: Vec<_> = leases
            .iter()
            .filter(|l| l["path"].is_string() && requested.contains(&l["path"]))
            .cloned()
            .collect();
        if selected.is_empty()
            || !matches!(
                tokio::time::timeout(
                    std::time::Duration::from_secs(8),
                    check_activity(app, &self.admission, &selected, "running")
                )
                .await,
                Ok(Ok(()))
            )
        {
            return json!({"permissions":{},"scope":"turn"});
        }
        let paths: Vec<_> = selected.iter().map(|l| &l["path"]).collect();
        json!({"permissions":{"fileSystem":{"write":paths}},"scope":"turn"})
    }
    pub fn acquires(&self, alias: &str) -> bool {
        !self.contains(alias) && self.mcp.acquisition(alias).is_some()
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
        if let Ok(answer) = &result
            && !self.contains(name)
            && let Some(tool) = self.mcp.acquisition(name)
        {
            return match acquired::confirm(app, &self.admission, tool, args, answer).await {
                Ok(leases) => ToolResponse {
                    leases,
                    ..Self::response(result, false)
                },
                Err(e) => ToolResponse {
                    uncertain: true,
                    ..Self::response(Err(e), false)
                },
            };
        }
        Self::response(result, self.contains(name))
    }
    pub(super) fn response(result: Result<Value>, workflow: bool) -> ToolResponse {
        let uncertain = matches!(&result,Err(p) if p.1=="mcp_outcome_unknown" || (workflow && p.0.is_server_error()));
        let (success, text, removed) = match result {
            Ok(mut v) => {
                let removed = if workflow { 0 } else { deduplicate(&mut v) };
                (v["isError"] != true, v.to_string(), removed)
            }
            Err(p) => (false, format!("{}: {}", p.1, p.2), 0),
        };
        let original = text.len() + removed;
        let truncated = text.len() > 1_000_000;
        let text = if text.len() > 1_000_000 {
            format!(
                "{}\n[output truncated]",
                &text[..text.floor_char_boundary(1_000_000)]
            )
        } else {
            text
        };
        ToolResponse {
            metrics: json!({"originalBytes":original,"bridgeBytes":text.len(),
                "deduplicated":removed>0,"bridgeTruncated":truncated}),
            result: json!({"success":success,"contentItems":[{"type":"inputText","text":text}]}),
            uncertain,
            leases: vec![],
        }
    }
}
// Preserve standard MCP content, annotations and errors. Only elide the optional
// structured mirror when its entire JSON value matches the sole text block.
fn deduplicate(v: &mut Value) -> usize {
    let Some([item]) = v["content"].as_array().map(Vec::as_slice) else {
        return 0;
    };
    let Some(text) = item["text"].as_str() else {
        return 0;
    };
    if item["type"] != "text"
        || !v["structuredContent"].is_object()
        || text.len() > 2_000_000
        || serde_json::from_str::<Value>(text).ok().as_ref() != v.get("structuredContent")
    {
        return 0;
    }
    let removed = r#","structuredContent":"#.len() + v["structuredContent"].to_string().len();
    if let Some(fields) = v.as_object_mut() {
        fields.remove("structuredContent");
    }
    removed
}

#[test]
fn removes_only_equivalent_mcp_mirrors() {
    let mut v = json!({"content":[{"type":"text","text":"{ \"a\": 1 }"}],"structuredContent":{"a":1},"isError":false});
    let size = v.to_string().len();
    let removed = deduplicate(&mut v);
    assert_eq!(size, removed + v.to_string().len());
    assert!(removed > 0 && v["content"].is_array());
    v["structuredContent"] = json!({"b":1});
    assert_eq!(deduplicate(&mut v), 0);
    assert_eq!(v["structuredContent"]["b"], 1);
}

async fn workspace(app: &App, admission: &str, op: &str, input: Value) -> Result<Value> {
    app.service(
        "/agent/workspace",
        &json!({"admissionRef":admission,"operation":op,"input":input}),
    )
    .await
}

pub(super) fn local_path(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(DENIED);
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        // Check before touching the filesystem as well as after resolving
        // junctions. Require ordinary drive paths, never UNC or devices.
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return Err(DENIED);
        };
        let s = path.to_str().ok_or(DENIED)?;
        let s = match prefix.kind() {
            Prefix::Disk(_) => s,
            Prefix::VerbatimDisk(_) => s.strip_prefix(r"\\?\").ok_or(DENIED)?,
            _ => return Err(DENIED),
        };
        if s[2..].contains(':') || s.split(['\\', '/']).any(|p| p.ends_with(['.', ' '])) {
            return Err(DENIED);
        }
        Ok(PathBuf::from(s))
    }
    #[cfg(not(windows))]
    Ok(path.to_owned())
}

async fn directory(path: &Path) -> Result<PathBuf> {
    let path = local_path(path)?;
    let path = local_path(&tokio::fs::canonicalize(path).await?)?;
    if !tokio::fs::metadata(&path).await?.is_dir() {
        return Err(DENIED);
    }
    Ok(path)
}

fn overlaps(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    let (a, b) = (
        PathBuf::from(a.to_string_lossy().to_uppercase()),
        PathBuf::from(b.to_string_lossy().to_uppercase()),
    );
    #[cfg(windows)]
    let (a, b) = (a.as_path(), b.as_path());
    a.starts_with(b) || b.starts_with(a)
}

async fn worktree(data: &Path, value: &Value) -> Result<PathBuf> {
    let root = directory(Path::new(string(&value["path"])?)).await?;
    if root.parent().is_none() || overlaps(&root, data) {
        return Err(DENIED);
    }
    Ok(root)
}

async fn confirm_lease(data: &Path, lease: &Value, receipt: &Value) -> Result<()> {
    if receipt["stopRequested"] != false || receipt["state"] == "released" {
        return Err(CONFLICT);
    }
    if receipt["id"] != string(&lease["workspaceId"])?
        || receipt["leaseId"] != string(&lease["leaseId"])?
        || worktree(data, receipt).await? != Path::new(string(&lease["path"])?)
    {
        return Err(DENIED);
    }
    Ok(())
}

fn activity_input(lease: &Value, status: &str) -> Value {
    // Core orders activity per session. A heartbeat and a command can
    // share a millisecond and arrive out of order. An older acknowledgement
    // may report a different status, but still carries the current stop flag.
    static NEXT: AtomicI64 = AtomicI64::new(0);
    let millis = time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000;
    NEXT.fetch_max(millis as i64, Ordering::Relaxed);
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    let status = match status {
        "waiting_for_input" => "awaiting_question",
        "queued" => "running",
        other => other,
    };
    json!({"workspaceId":lease["workspaceId"],"leaseId":lease["leaseId"],
        "requestId":id(),"sequence":sequence,"status":status})
}

pub async fn check_activity(
    app: &App,
    admission: &str,
    leases: &[Value],
    status: &str,
) -> Result<()> {
    if leases.is_empty() {
        return Ok(());
    }
    let data = directory(&app.data).await?;
    for lease in leases {
        let receipt = workspace(app, admission, "activity", activity_input(lease, status)).await?;
        confirm_lease(&data, lease, &receipt).await?;
    }
    Ok(())
}

fn release_input(generation: &Value, closed: bool) -> Result<Value> {
    // Each run already has a unique, durably journaled generation UUID.
    // Reuse it for retries, including recovery after a lost HTTP response.
    let request = uuid(string(generation)?)?;
    Ok(json!({
        "requestId":request, "generation":generation, "writerScopeClosed":closed
    }))
}

pub async fn release(app: &App, admission: &str, generation: &Value, closed: bool) -> Result<()> {
    let receipt = workspace(
        app,
        admission,
        "release_all",
        release_input(generation, closed)?,
    )
    .await?;
    if receipt["state"] != "released" {
        return Err(CONFLICT);
    }
    Ok(())
}
async fn instructions(app: &App, job: &Job, start: &mut Startup<'_>) -> Result<Vec<String>> {
    let config = &job.session["configuration"];
    let mut parts = vec![];
    if !array(&config["skills"]).is_empty() {
        let sid = &job.session["ref"]["id"];
        let snapshot = json!({
            "admissionRef":job.auth["admissionRef"],
            "configurationId":sid, "requestId":sid, "skills":config["skills"]
        });
        let pin = start
            .request(app, "/agent/skills/snapshots", &snapshot)
            .await?;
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
        // Harness's legacy workspace context includes host paths. Replace
        // those with the exact, leased worktree selection below.
        if i["id"] != "workspace" {
            parts.push(string(&i["text"])?.into())
        }
    }
    Ok(parts)
}
pub async fn prepare(
    app: &App,
    job: &Job,
    dir: &Path,
    leases: &mut Vec<Value>,
    start: &mut Startup<'_>,
) -> Result<(native::Config, native::Turn, Arc<Bridge>)> {
    let admission = string(&job.auth["admissionRef"])?;
    let admitted = start
        .request(
            app,
            "/agent/admit",
            &json!({"admissionRef":admission,"generation":job.snapshot["generation"]}),
        )
        .await?;
    start.stage("account");
    let conn = &job.session["configuration"]["connection"];
    let account = accounts::get(app, "agent", string(&conn["id"])?).await?;
    if conn["revision"] != account.revision {
        return Err(CONFLICT);
    }
    start.stage("directory");
    tokio::fs::create_dir(dir).await?;
    start.stage("skills");
    let mut parts = instructions(app, job, start).await?;
    start.stage("directory");
    let mut roots = vec![];
    let data = directory(&app.data).await?;
    let mut selection = vec![];
    for r in array(&job.input["resources"]) {
        start.stage("workspace.resolve");
        if r["kind"] != "worktree" {
            return Err(UNSUPPORTED);
        }
        let rev = string(&r["revision"])?
            .parse::<u64>()
            .map_err(|_| INVALID)?;
        let w = start
            .request(
                app,
                "/agent/workspace",
                &json!({"admissionRef":admission,"operation":"resolve",
                "input":{"workspaceId":string(&r["id"])?,"expectedRevision":rev}}),
            )
            .await?;
        if w["id"] != r["id"] {
            return Err(DENIED);
        }
        let path = worktree(&data, &w).await?;
        let mut lease = json!({"workspaceId":w["id"],"leaseId":id(),"requestId":id(),"title":crate::PROVIDER,"viewerPath":"/"});
        start.stage("workspace.lease");
        let receipt = start
            .request(
                app,
                "/agent/workspace",
                &json!({"admissionRef":admission,"operation":"lease","input":lease}),
            )
            .await?;
        // Acquiring the lease can change participation.revision. The binding
        // to the requested tree, lease ID and canonical path must not change.
        lease["path"] = json!(path.to_str().ok_or(DENIED)?);
        confirm_lease(&data, &lease, &receipt).await?;
        roots.push(path);
        leases.push(lease);
        selection.push(json!({"path":roots.last(),"id":r["id"],"revision":rev}));
    }
    if !roots.is_empty() {
        parts.push(format!(
            "Use the available file tools in the following leased worktrees. Use Core for version control. Authorized worktrees: {}",
            json!(selection)
        ));
    }
    let workflow = admitted["ceiling"]["workflow"].clone();
    let services = workflow::definitions(&workflow);
    start.stage("mcp");
    let mcp = start
        .retry(|| mcp::Mcp::load(app, admission, &job.input["mcp"]))
        .await?;
    if mcp.can_acquire() {
        parts.push("For edits without a leased worktree, use the available Core workspace preparation or lease acquisition tools with fresh requestId and leaseId UUIDs. Use the returned absolute worktree path as workdir and absolute patch paths. The provider handles lease renewal and release at the end of the run.".into());
        if crate::APP_ID == "haas.codex-provider"
            && !matches!(account.approval_mode, accounts::ApprovalMode::FullAccess)
        {
            parts.push("For a newly acquired worktree, request_permissions with file_system.write containing exactly that absolute directory for this turn before editing.".into());
        }
    }
    let mut tools = mcp.definitions();
    tools.extend(services.iter().cloned());
    let bridge = Arc::new(Bridge {
        mcp,
        workflow,
        services,
        admission: admission.into(),
    });
    start.stage("attachments");
    let (images, files) = delivery::files(app, job, dir).await?;
    let mut text = job.input["input"]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if !files.is_empty() {
        text.push_str("\n\n");
        text.push_str(&files)
    }
    start.stage("model");
    let config = crate::native_config(app, &account, local_path(dir)?);
    let selected = &job.input["selection"];
    let model = match selected["model"].as_str().filter(|v| !v.is_empty()) {
        Some(model) => model.to_owned(),
        None => string(&native::models(config.clone()).await?["defaultModel"])?.to_owned(),
    };
    let turn = native::Turn {
        approval: account.approval_mode,
        native_tools: job.session["configuration"]["nativeTools"] != "none",
        roots,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_local_worktrees_disjoint_from_provider_data() {
        let parent = tempfile::tempdir().unwrap();
        let private = parent.path().join("provider");
        let child = private.join("runs");
        let sibling = parent.path().join("provider-code");
        let file = parent.path().join("file");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        std::fs::write(&file, "").unwrap();
        let data = directory(&private).await.unwrap();
        for path in [
            Path::new("relative"),
            parent.path(),
            &private,
            &child,
            &file,
            data.ancestors().last().unwrap(),
        ] {
            assert!(worktree(&data, &json!({"path":path})).await.is_err());
        }
        assert_eq!(
            worktree(&data, &json!({"path":sibling})).await.unwrap(),
            directory(&sibling).await.unwrap()
        );
        #[cfg(unix)]
        {
            let alias = parent.path().join("alias");
            std::os::unix::fs::symlink(&private, &alias).unwrap();
            assert!(worktree(&data, &json!({"path":alias})).await.is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_drive_paths_are_normalized_without_accepting_network_paths() {
        assert_eq!(
            local_path(Path::new(r"\\?\C:\Repo\app")).unwrap(),
            Path::new(r"C:\Repo\app")
        );
        for path in [
            r"\\server\share\repo",
            r"\\?\UNC\server\share\repo",
            r"\\.\C:\Repo",
            r"C:relative",
            r"\\?\C:\Repo.\app",
        ] {
            assert!(local_path(Path::new(path)).is_err());
        }
        assert!(overlaps(Path::new(r"C:\Data"), Path::new(r"c:\data\app")));
    }

    #[tokio::test]
    async fn lease_must_still_identify_the_same_tree_and_not_be_revoked() {
        let provider = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let data = directory(provider.path()).await.unwrap();
        let path = directory(repo.path()).await.unwrap();
        let lease = json!({"workspaceId":"tree","leaseId":id(),"path":path});
        let receipt = json!({"id":"tree","leaseId":lease["leaseId"],"path":repo.path(),
            "state":"awaiting_question","stopRequested":false,"revision":3});
        confirm_lease(&data, &lease, &receipt).await.unwrap();
        for (field, bad) in [
            ("id", json!("other")),
            ("leaseId", json!(id())),
            ("path", json!(other.path())),
            ("stopRequested", json!(true)),
            ("stopRequested", Value::Null),
            ("state", json!("released")),
        ] {
            let mut denied = receipt.clone();
            denied[field] = bad;
            assert!(confirm_lease(&data, &lease, &denied).await.is_err());
        }
    }

    #[test]
    fn activity_sequence_is_monotonic_and_release_can_be_retried() {
        let lease = json!({"workspaceId":"tree","leaseId":id(),"path":"private"});
        let a = activity_input(&lease, "running");
        let b = activity_input(&lease, "waiting_for_input");
        assert!(a["sequence"].as_i64().unwrap() < b["sequence"].as_i64().unwrap());
        assert_eq!(b["status"], "awaiting_question");
        assert!(b.get("path").is_none());
        let generation = json!(id());
        let first = release_input(&generation, true).unwrap();
        assert_eq!(first, release_input(&generation, true).unwrap());
        assert_eq!(first["writerScopeClosed"], true);
        assert_eq!(
            release_input(&generation, false).unwrap()["writerScopeClosed"],
            false
        );
        assert_ne!(
            first["requestId"],
            release_input(&json!(id()), true).unwrap()["requestId"]
        );
    }
}
