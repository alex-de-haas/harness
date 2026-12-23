//! Newline-delimited Codex app-server RPC. Never put secrets into argv,
// inherited process variables, diagnostics, or a shared Codex home.
use super::*;
use std::collections::VecDeque;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::time::{Duration, timeout};

// One encoded 32 MiB generated image, with room for its envelope.
const MAX_LINE: u64 = 46 * 1024 * 1024;

pub(crate) struct Rpc {
    scope: scope::Scope,
    process: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    frame: Vec<u8>,
    sequence: u64,
    pub queued: VecDeque<Value>,
}

fn process(config: &Config) -> Result<tokio::process::Command> {
    if !config.home.is_absolute() || !config.cwd.is_absolute() {
        return Err(protocol());
    }
    let mut cmd = tokio::process::Command::new(crate::cli::binary(&config.codex)?);
    cmd.env_clear();
    for key in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "OS",
        "TMP",
        "TEMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "TZ",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    for key in [
        "HOME",
        "USERPROFILE",
        "CODEX_HOME",
        "APPDATA",
        "LOCALAPPDATA",
    ] {
        cmd.env(key, &config.home);
    }
    cmd.current_dir(&config.cwd)
        .arg("app-server")
        .args([
            "-c",
            if config.api_key.is_some() {
                "cli_auth_credentials_store=\"ephemeral\""
            } else {
                "cli_auth_credentials_store=\"file\""
            },
        ])
        .args(["-c", "features.default_mode_request_user_input=true"])
        .args(["-c", "features.multi_agent=true"])
        .args(["-c", "features.skip_host_skill_discovery=true"])
        .args(["-c", "features.request_permissions_tool=true"])
        .args(["-c", "hooks={}"])
        .args(["-c", "mcp_servers={}"])
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // Native shell, patch and Code Mode are provided by the installed CLI.
    // Keep unrelated integrations disabled and route MCP through Core.
    for feature in [
        "apps",
        "hooks",
        "shell_snapshot",
        "computer_use",
        "plugins",
        "remote_plugin",
        "plugin_sharing",
        "browser_use",
        "browser_use_external",
        "browser_use_full_cdp_access",
        "view_image",
        "in_app_browser",
        "in_app_local_automation",
        "workspace_dependencies",
        "skill_mcp_dependency_install",
        "skill_search",
    ] {
        cmd.arg("-c").arg(format!("features.{feature}=false"));
    }
    #[cfg(windows)]
    cmd.args(["-c", r#"windows.sandbox="unelevated""#])
        .creation_flags(0x08000000); // CREATE_NO_WINDOW
    scope::Scope::configure(&mut cmd);
    Ok(cmd)
}

#[test]
fn native_tools_and_code_mode_are_enabled_without_extra_mcp_servers() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        codex: std::env::current_exe().unwrap(),
        home: dir.path().to_owned(),
        cwd: dir.path().to_owned(),
        api_key: None,
    };
    let cmd = process(&config).unwrap();
    let args: Vec<_> = cmd
        .as_std()
        .get_args()
        .map(|arg| arg.to_str().unwrap())
        .collect();
    assert!(!args.iter().any(|arg| arg.starts_with("features.code_mode")));
    for disabled in ["computer_use", "view_image", "plugins", "hooks"] {
        let flag = format!("features.{disabled}=false");
        assert!(args.windows(2).any(|pair| pair == ["-c", &flag]), "{flag}");
    }
    assert!(args.windows(2).any(|pair| pair == ["-c", "mcp_servers={}"]));
    assert!(!args.iter().any(|a| a.contains("127.0.0.1")
        || a.contains("shell_tool=false")
        || a.contains("unified_exec=false")));
}

impl Rpc {
    pub fn process_id(&self) -> Result<u32> {
        self.process.id().ok_or_else(protocol)
    }
    pub async fn start(config: &Config) -> Result<Self> {
        let mut command = process(config)?;
        // A freshly installed Unix binary can still have a writer closing
        // its descriptor. ETXTBSY proves exec did not run any user code.
        #[cfg(unix)]
        let mut process = {
            let mut attempts = 0;
            loop {
                match command.spawn() {
                    Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && attempts < 3 => {
                        attempts += 1;
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    result => break result?,
                }
            }
        };
        #[cfg(not(unix))]
        let mut process = command.spawn()?;
        let mut rpc = Self {
            scope: scope::Scope::attach(&process)?,
            input: process.stdin.take().ok_or_else(protocol)?,
            output: BufReader::new(process.stdout.take().ok_or_else(protocol)?),
            process,
            frame: vec![],
            sequence: 0,
            queued: VecDeque::new(),
        };
        rpc.call(
            "initialize",
            json!({
                "clientInfo":{"name":"haas-codex-provider","version":env!("CARGO_PKG_VERSION")},
                "capabilities":{"experimentalApi":true}
            }),
        )
        .await?;
        rpc.write(json!({"method":"initialized","params":{}}))
            .await?;
        if let Some(key) = &config.api_key {
            let login = rpc
                .call("account/login/start", json!({"type":"apiKey","apiKey":key}))
                .await?;
            if login["type"] != "apiKey" {
                return Err(protocol());
            }
        }
        Ok(rpc)
    }

    pub async fn send(&mut self, method: &str, params: Value) -> Result<u64> {
        self.sequence += 1;
        self.write(json!({"id":self.sequence,"method":method,"params":params}))
            .await?;
        Ok(self.sequence)
    }

    pub async fn write(&mut self, value: Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(&value)?;
        bytes.push(b'\n');
        timeout(Duration::from_secs(10), self.input.write_all(&bytes))
            .await
            .map_err(|_| protocol())??;
        Ok(())
    }

    // read_until retains a partial frame across cancelled select! branches.
    pub async fn read(&mut self) -> Result<Value> {
        let remaining = MAX_LINE.saturating_sub(self.frame.len() as u64);
        let n = (&mut self.output)
            .take(remaining)
            .read_until(b'\n', &mut self.frame)
            .await?;
        if n == 0 || self.frame.last() != Some(&b'\n') {
            return Err(protocol());
        }
        let value = serde_json::from_slice(&self.frame).map_err(|_| protocol())?;
        self.frame.clear();
        if self.frame.capacity() > 1024 * 1024 {
            self.frame.shrink_to(8192);
        }
        Ok(value)
    }

    pub async fn reject(&mut self, id: &Value) -> Result<()> {
        self.write(json!({"id":id,"error":{"code":-32601,"message":"Unsupported or out-of-scope request"}})).await
    }

    // The setup phase has a single RPC in flight. Preserve notifications
    // racing turn/start so that no first token or approval can be lost.
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        timeout(Duration::from_secs(45), async {
            let id = self.send(method, params).await?;
            let mut size = 0;
            loop {
                let message = self.read().await?;
                if !message["method"].is_null() {
                    if method == "turn/start"
                        || (method == "thread/resume"
                            && message["method"] == "thread/tokenUsage/updated")
                        || (method == "account/login/start"
                            && message["method"] == "account/login/completed")
                    {
                        size += message.to_string().len();
                        if self.queued.len() >= 512 || size > 8 * 1024 * 1024 {
                            return Err(protocol());
                        }
                        self.queued.push_back(message);
                    } else if !message["id"].is_null() {
                        self.reject(&message["id"]).await?;
                    }
                } else if message["id"] == id {
                    if !message["error"].is_null() || message.get("result").is_none() {
                        return Err(protocol());
                    }
                    return Ok(message["result"].clone());
                }
            }
        })
        .await
        .map_err(|_| protocol())?
    }

    pub async fn close(mut self) -> Result<()> {
        #[cfg(target_os = "macos")]
        let pid = self.process_id()?;
        drop(self.input);
        drop(self.output);
        let closed = self.scope.close().await;
        match timeout(Duration::from_secs(2), self.process.wait()).await {
            Ok(status) => {
                status?;
            }
            Err(_) => self.process.kill().await?,
        }
        #[cfg(target_os = "macos")]
        scope::verify_closed(pid).await?;
        closed
    }
}
