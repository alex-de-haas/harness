const OLLAMA: bool = true;
pub const APP_ID: &str = "haas.ollama-provider";
const PROVIDER: &str = "Ollama Provider";
const PORT: &str = "3599";
const LIVE_INPUT: bool = false;
const CAPS: &[&str] = &[
    "session.resume",
    "mcp.core",
    "mcp.apps",
    "native-tools.none",
    "skills.catalog",
    "skills.exclusive-selection",
    "model.change-on-resume",
    "decisions.questions",
    "workflow.consumer",
    "workflow.subagents",
    "workflow.profile-management",
];
mod native;
async fn executable(_: &Path) -> Result<PathBuf> {
    Ok(PathBuf::new())
}
#[path = "../../../providers/runtime/accounts.rs"]
mod accounts;
#[path = "../../../providers/agent/mod.rs"]
mod agent;
#[path = "../../../providers/runtime/protocol.rs"]
mod protocol;
include!("../../../providers/runtime/main.rs");
