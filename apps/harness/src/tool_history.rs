//! Public row metadata is separate from the owner-only diagnostic payload.
use super::*;
use file_changes::Changes;
use futures_util::TryStreamExt;
use sqlx::{Row, SqliteConnection};

pub(super) fn compact(tool: &Value) -> Value {
    let mut row = json!({"id":tool["id"],"name":tool["name"],"state":tool["state"],"source":tool["source"],
        "durationMs":tool["command"]["durationMs"].as_u64().or_else(||tool["durationMs"].as_u64())});
    describe(tool, &mut row);
    row
}

fn completed(tool: &Value) -> bool {
    matches!(tool["state"].as_str(), Some("completed" | "succeeded"))
}

// Only recognized executable and subcommand names can persist in history.
// Paths, arbitrary arguments, scripts and environment values stay in diagnostics.
fn command_label(command: &str) -> Option<String> {
    const PROGRAMS: &[&str] = &[
        "git",
        "rg",
        "npm",
        "npx",
        "pnpm",
        "yarn",
        "cargo",
        "rustc",
        "node",
        "python",
        "python3",
        "dotnet",
        "docker",
        "go",
        "make",
        "ls",
        "cat",
        "sed",
        "grep",
        "find",
        "echo",
        "pwd",
        "get-content",
        "get-childitem",
        "get-location",
        "select-string",
        "set-location",
        "bash",
        "sh",
        "zsh",
        "pwsh",
        "powershell",
        "cmd",
    ];
    const OPTIONS: &[&str] = &[
        "status",
        "diff",
        "log",
        "show",
        "branch",
        "add",
        "commit",
        "fetch",
        "ls-files",
        "rev-parse",
        "checkout",
        "restore",
        "test",
        "run",
        "build",
        "check",
        "lint",
        "clippy",
        "fmt",
        "ci",
        "install",
        "dev",
        "exec",
        "vitest",
        "tsc",
        "vite",
        "playwright",
        "version",
        "--version",
        "--help",
        "--stat",
        "--short",
        "--check",
        "--oneline",
        "--files",
        "-n",
        "-p",
        "--locked",
        "--release",
        "--all-targets",
        "--all-features",
        "--",
    ];
    // Codex can wrap commands in a login shell or an absolute PowerShell path.
    let mut command = command.trim();
    for _ in 0..2 {
        let (program, rest) = if let Some(quoted) = command.strip_prefix('"') {
            quoted.split_once('"')?
        } else {
            command
                .split_once(char::is_whitespace)
                .unwrap_or((command, ""))
        };
        let executable = program.rsplit(['/', '\\']).next()?.trim_end_matches(".exe");
        let lower = executable.to_ascii_lowercase();
        if !PROGRAMS.contains(&lower.as_str()) {
            return None;
        }
        let rest = rest.trim();
        if matches!(
            lower.as_str(),
            "bash" | "sh" | "zsh" | "pwsh" | "powershell" | "cmd"
        ) && let Some((flag, inner)) = rest.split_once(char::is_whitespace)
            && matches!(
                flag.to_ascii_lowercase().as_str(),
                "-c" | "-lc" | "-command" | "/c"
            )
        {
            command = inner.trim().trim_matches(['"', '\'']);
            continue;
        }
        let mut label = executable.to_owned();
        for word in rest.split_whitespace() {
            if label.len() + word.len() > 96 || !OPTIONS.contains(&word) {
                label.push_str(" …");
                break;
            }
            label.push(' ');
            label.push_str(word);
        }
        return Some(label);
    }
    None
}

fn from_input(input: &Value) -> Option<Changes> {
    if input["truncated"] == true {
        return None;
    }
    Changes::collect(input["changes"].as_array()?)
}

fn from_output(output: &str) -> Option<Changes> {
    // Older Codex providers rendered the completed changes as one object per line.
    let files = output
        .lines()
        .map(serde_json::from_str)
        .collect::<serde_json::Result<Vec<Value>>>()
        .ok()?;
    if files.iter().any(|file| !file.is_object()) {
        return None;
    }
    Changes::collect(&files)
}

pub(super) fn describe(tool: &Value, row: &mut Value) {
    match tool["name"].as_str() {
        Some("FileChange") if completed(tool) => {
            let changes = Changes::try_from(&tool["fileChanges"])
                .ok()
                .or_else(|| {
                    if tool["truncated"] == true || tool["outputMetrics"]["headBytes"].is_number() {
                        return None;
                    }
                    from_output(tool["output"].as_str()?)
                })
                .or_else(|| {
                    if tool["inputPreview"].is_string()
                        || tool["inputMetrics"]["headBytes"].is_number()
                    {
                        return None;
                    }
                    from_input(&tool["input"])
                });
            if let Some(changes) = changes {
                row["fileChanges"] = json!(changes);
            }
        }
        Some("Command" | "Bash") => {
            if let Some(label) = tool["input"]["command"]
                .as_str()
                .or_else(|| tool["commandLabel"].as_str())
                .and_then(command_label)
            {
                row["commandLabel"] = json!(label);
            }
        }
        Some(name) if name.starts_with("mcp_") => {
            if let Some(source) = tool["toolSource"]
                .as_str()
                .filter(|s| s.len() <= 128 && !s.contains(char::is_control))
            {
                row["toolSource"] = json!(source);
            }
        }
        _ => {}
    }
}

// Match root calls for the already authorized chat by their stable
// identity, never by position, since the provider window can slide or reorder.
pub(super) async fn attach(
    db: &mut SqliteConnection,
    chat: &str,
    messages: &mut [Value],
) -> Result<()> {
    let mut rows = HashMap::new();
    for (index, row) in messages
        .iter()
        .enumerate()
        .filter(|(_, row)| row["role"] == "tool")
    {
        let Some(id) = row["id"].as_str() else {
            continue;
        };
        rows.insert(id.to_owned(), index);
    }
    if rows.is_empty() {
        return Ok(());
    }
    let mut calls = sqlx::query(
        "SELECT d.seq,d.job,d.tool,d.name,d.signature,r.cleared FROM jobs j
         JOIN diagnostic_calls d ON d.job=j.id JOIN diagnostic_runs r ON r.job=j.id
         WHERE j.chat=? AND d.agent='root'",
    )
    .bind(chat)
    .fetch(&mut *db);
    let mut signatures = HashMap::new();
    let mut missing = HashMap::new();
    while let Some(call) = calls.try_next().await? {
        let id = format!(
            "{}:tool:{}",
            call.get::<&str, _>("job"),
            json!(call.get::<&str, _>("tool"))
        );
        let Some(&index) = rows.get(&id) else {
            continue;
        };
        let row = &mut messages[index];
        if row["text"] != call.get::<&str, _>("name") {
            continue;
        }
        let seq = call.get::<i64, _>("seq");
        row["diagnosticId"] = json!(seq);
        if call.get::<bool, _>("cleared") {
            row["cleared"] = json!(true);
        } else if (row["text"] == "FileChange" && completed(row) && row["fileChanges"].is_null())
            || (matches!(row["text"].as_str(), Some("Command" | "Bash"))
                && row["commandLabel"].is_null())
        {
            missing.insert(seq, index);
        }
        if let Some(signature) = call.get::<Option<String>, _>("signature") {
            signatures.insert(index, signature);
        }
    }
    drop(calls);
    // Compare complete argument signatures, not abbreviated command labels.
    let mut next = HashMap::new();
    for index in (0..messages.len()).rev() {
        if messages[index]["role"] != "tool" {
            next.clear();
        } else if let Some(signature) = signatures.remove(&index)
            && let Some(later) = next.insert(signature, index)
            && messages[index]["state"] == "failed"
        {
            messages[index]["retryId"] = messages[later]["id"].clone();
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    recover_labels(db, messages, missing).await
}

// Only fetch unclipped retained evidence for old rows missing the compact summary.
async fn recover_labels(
    db: &mut SqliteConnection,
    messages: &mut [Value],
    missing: HashMap<i64, usize>,
) -> Result<()> {
    let ids = missing.keys().copied().collect::<Vec<_>>();
    let mut fragments = sqlx::query(
        "SELECT p.call,p.side,f.body FROM diagnostic_parts p
         JOIN diagnostic_fragments f ON f.call=p.call AND f.side=p.side
         WHERE p.call IN (SELECT value FROM json_each(?)) AND NOT p.clipped AND NOT p.summary
         AND (p.side='input' OR (p.terminal AND p.side='output'
            AND EXISTS (SELECT 1 FROM diagnostic_calls c WHERE c.seq=p.call AND c.name='FileChange')))")
        .bind(json!(ids).to_string()).fetch(db);
    while let Some(part) = fragments.try_next().await? {
        let Some(&index) = missing.get(&part.get::<i64, _>("call")) else {
            continue;
        };
        let row = &mut messages[index];
        let body = part.get::<&str, _>("body");
        if part.get::<&str, _>("side") == "output" {
            if let Some(changes) = from_output(body) {
                row["fileChanges"] = json!(changes);
            }
            continue;
        }
        let Ok(input) = serde_json::from_str::<Value>(body) else {
            continue;
        };
        if row["text"] != "FileChange" {
            row["commandLabel"] = json!(input["command"].as_str().and_then(command_label));
        } else if row["fileChanges"].is_null() {
            row["fileChanges"] = json!(from_input(&input));
        }
    }
    Ok(())
}
