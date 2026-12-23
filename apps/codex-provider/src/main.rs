mod accounts;
#[path = "../../../providers/agent/mod.rs"]
mod agent;
#[path = "../../../providers/file_changes.rs"]
mod file_changes;
#[path = "../../../providers/agent/scope.rs"]
mod scope;
const PROVIDER: &str = "Codex Provider";
const LIVE_INPUT: bool = true;
const CAPS: &[&str] = &[
    "session.resume",
    "subagents.native",
    "output.images",
    "mcp.core",
    "mcp.apps",
    "skills.catalog",
    "skills.exclusive-selection",
    "model.change-on-resume",
    "decisions.questions",
    "decisions.next-turn",
    "connections.usage",
    "workflow.consumer",
    "workflow.subagents",
    "workflow.profile-management",
];
fn native_config(app: &App, a: &accounts::Account, cwd: PathBuf) -> native::Config {
    native::Config {
        codex: app.executable.clone(),
        cwd,
        home: a.home.clone(),
        api_key: a.api_key.clone(),
    }
}
mod cli;
mod native;
mod speech;

pub const APP_ID: &str = "haas.codex-provider";
const DATABASE: &str = "codex.sqlite";
const PORT: &str = "3597";
fn additional_routes() -> Router<App> {
    speech::routes()
}
fn start_services(app: &App) {
    tokio::spawn(speech::run_catalog(app.clone()));
}
async fn executable(data: &Path) -> Result<PathBuf> {
    let command = std::env::var_os("HAAS_CODEX_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| "codex".into());
    cli::check(&command, data, Duration::from_secs(8)).await
}
include!("../../../providers/agent/service.rs");
