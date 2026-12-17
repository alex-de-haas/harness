const OLLAMA: bool = false;
pub const APP_ID: &str = "haas.claude-code-provider";
const PROVIDER: &str = "Claude Code Provider";
const PORT: &str = "3598";
const LIVE_INPUT: bool = false;
const CAPS: &[&str] = &[
    "session.resume",
    "subagents.native",
    "mcp.core",
    "mcp.apps",
    "native-tools.none",
    "skills.catalog",
    "skills.exclusive-selection",
    "model.change-on-resume",
    "decisions.questions",
    "connections.usage",
    "workflow.consumer",
    "workflow.subagents",
    "workflow.profile-management",
];
mod cli;
mod native;
#[path = "../../../providers/agent/scope.rs"]
mod scope;
async fn executable(data: &Path) -> Result<PathBuf> {
    let path = std::env::var_os("HAAS_CLAUDE_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| "claude".into());
    cli::check(&path, data, Duration::from_secs(8)).await
}
#[path = "../../../providers/runtime/accounts.rs"]
mod accounts;
#[path = "../../../providers/agent/mod.rs"]
mod agent;
#[path = "../../../providers/runtime/protocol.rs"]
mod protocol;
include!("../../../providers/runtime/main.rs");
