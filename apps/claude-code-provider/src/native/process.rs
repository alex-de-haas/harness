//! One stream-json child per turn. Both directions use bounded JSON lines.
//! Keep the process-group owner ahead of Child so a dropped future also
//! terminates the native helpers before the child can be reaped.
use super::*;
use crate::{accounts::ApprovalMode, scope::Scope};
use std::process::Stdio;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
};

const MAX_LINE: usize = 40 * 1024 * 1024;
const BUILTINS: &str = "AskUserQuestion,Bash,Edit,Write,Read,Glob,Grep,NotebookEdit,Agent,Task,TaskOutput,TaskStop,WebSearch,WebFetch";

pub(super) fn command(
    config: &Config,
    run: Option<(&Turn, &str)>,
) -> Result<tokio::process::Command> {
    let mut cmd = crate::cli::isolated(&config.executable, &config.home)?;
    let token = config
        .api_key
        .as_deref()
        .filter(|key| !key.trim().is_empty())
        .ok_or_else(protocol)?;
    let auth = match config.auth.as_str() {
        "api-key" => "ANTHROPIC_API_KEY",
        "claude-token" => "CLAUDE_CODE_OAUTH_TOKEN",
        _ => return Err(protocol()),
    };
    cmd.env(auth, token)
        .env("CLAUDE_CODE_ENTRYPOINT", "sdk-cli");
    if !config.endpoint.is_empty() {
        let url = reqwest::Url::parse(&config.endpoint).map_err(|_| protocol())?;
        if url.scheme() != "http"
            || !matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
        {
            return Err(protocol());
        }
        cmd.env("ANTHROPIC_BASE_URL", &config.endpoint);
    }
    let full = run.is_some_and(|(turn, _)| {
        turn.native_tools && matches!(turn.approval, ApprovalMode::FullAccess)
    });
    // Do not load project/user hooks, local MCP servers or plugins. The CLI
    // receives the run's approved definitions over its private stdio only.
    let mut settings =
        json!({"disableAllHooks":true,"enabledPlugins":{},"autoMemoryEnabled":false});
    if !full {
        settings["permissions"] = json!({"ask":["Bash","Edit","Write","NotebookEdit"]});
    }
    cmd.current_dir(&config.cwd)
        .stdin(Stdio::piped())
        .args([
            "-p",
            "--verbose",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
            "--forward-subagent-text",
            "--strict-mcp-config",
            "--setting-sources",
            "",
            "--no-chrome",
            "--disable-slash-commands",
            "--tools",
            if run.is_some_and(|(turn, _)| turn.native_tools) {
                BUILTINS
            } else {
                "AskUserQuestion"
            },
            "--permission-mode",
            if full { "bypassPermissions" } else { "manual" },
            "--settings",
        ])
        .arg(settings.to_string());
    if let Some((turn, session)) = run {
        if Uuid::parse_str(session).is_err() || !valid_model(&turn.model) {
            return Err(protocol());
        }
        cmd.arg(if turn.thread.is_some() {
            "--resume"
        } else {
            "--session-id"
        })
        .arg(session)
        // Even "default" overrides a previously selected model on resume.
        .arg("--model")
        .arg(&turn.model);
        if let Some(effort) = &turn.effort {
            if !matches!(effort.as_str(), "low" | "medium" | "high" | "xhigh" | "max") {
                return Err(protocol());
            }
            cmd.arg("--effort").arg(effort);
        }
        if turn.native_tools {
            for directory in &turn.roots {
                if !directory.is_absolute() {
                    return Err(protocol());
                }
                cmd.arg("--add-dir").arg(directory);
            }
        }
    } else {
        cmd.arg("--no-session-persistence");
    }
    Ok(cmd)
}

pub(super) struct Pipe {
    group: Scope,
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    frame: Vec<u8>,
}
impl Pipe {
    pub fn spawn(config: &Config, run: Option<(&Turn, &str)>) -> Result<Self> {
        if !config.cwd.is_absolute() {
            return Err(protocol());
        }
        let mut child = command(config, run)?.spawn()?;
        let group = Scope::attach(&child)?;
        let input = child.stdin.take().ok_or_else(protocol)?;
        let output = BufReader::new(child.stdout.take().ok_or_else(protocol)?);
        Ok(Self {
            group,
            child,
            input,
            output,
            frame: Vec::new(),
        })
    }
    pub fn pid(&self) -> Result<u32> {
        self.child.id().ok_or_else(protocol)
    }
    pub async fn send(&mut self, data: &Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(data)?;
        if bytes.len() > MAX_LINE {
            return Err(protocol());
        }
        bytes.push(b'\n');
        timeout(Duration::from_secs(8), self.input.write_all(&bytes))
            .await
            .map_err(|_| protocol())??;
        Ok(())
    }
    // A concurrent decision can preempt this future midway through a line.
    pub async fn read(&mut self) -> Result<Value> {
        loop {
            let buf = self.output.fill_buf().await?;
            if buf.is_empty() {
                return Err(protocol());
            }
            let end = buf.iter().position(|&b| b == b'\n');
            let n = end.unwrap_or(buf.len());
            if self.frame.len() + n > MAX_LINE {
                return Err(protocol());
            }
            self.frame.extend_from_slice(&buf[..n]);
            self.output.consume(n + usize::from(end.is_some()));
            if end.is_some() {
                let frame = std::mem::take(&mut self.frame);
                if frame.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                let value: Value = serde_json::from_slice(&frame).map_err(|_| protocol())?;
                return value.is_object().then_some(value).ok_or_else(protocol);
            }
        }
    }
    pub async fn close(mut self) -> Result<()> {
        #[cfg(target_os = "macos")]
        let pid = self.pid()?;
        drop(self.input);
        drop(self.output);
        let stopped = self.group.close().await;
        match timeout(Duration::from_secs(2), self.child.wait()).await {
            Ok(status) => {
                status?;
            }
            Err(_) => self.child.kill().await?,
        }
        #[cfg(target_os = "macos")]
        crate::scope::verify_closed(pid).await?;
        stopped
    }
}
