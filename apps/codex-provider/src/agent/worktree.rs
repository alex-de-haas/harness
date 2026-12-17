//! A private endpoint per native turn. No host paths or Docker options
//! are accepted from the CLI. The driver serializes writes and journals
//! them alongside other external effects.
use super::*;
use std::path::Path;
use tokio::net::TcpListener;

mod docker;
mod server;

pub(super) struct Scope {
    pub requests: mpsc::Receiver<server::Call>,
    task: Option<tokio::task::JoinHandle<()>>,
    roots: Vec<PathBuf>,
    mask: PathBuf,
}

impl Drop for Scope {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

impl Scope {
    pub async fn open(dir: &Path, roots: Vec<PathBuf>, turn: &mut native::Turn) -> Result<Self> {
        let (sender, requests) = mpsc::channel(8);
        let mask = bridge::local_path(dir)?.join("git-mask");
        let task = if roots.is_empty() {
            None
        } else {
            tokio::fs::File::create_new(&mask).await?;
            let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
            let token = format!("{}{}", id(), id());
            turn.worktree = Some(native::Worktree {
                port: listener.local_addr()?.port(),
                token: token.clone(),
            });
            Some(tokio::spawn(server::serve(listener, token, sender)))
        };
        Ok(Self {
            requests,
            task,
            roots,
            mask,
        })
    }

    pub fn select(&self, number: usize) -> Option<(PathBuf, PathBuf)> {
        Some((
            self.roots.get(number.checked_sub(1)?)?.clone(),
            self.mask.clone(),
        ))
    }
}

pub(super) async fn execute(
    paths: (PathBuf, PathBuf),
    key: String,
    mut call: server::Call,
) -> Result<(String, server::Call, std::result::Result<String, String>)> {
    let deadline = call.received + Duration::from_secs(140);
    let label = digest(&key);
    let response = tokio::select! {
        biased;
        _=call.reply.closed()=>return Err(CONFLICT),
        _=tokio::time::sleep_until(deadline)=>return Err(CONFLICT),
        result=docker::run(&paths.0, &paths.1, &label, &call.script)=>result?,
    };
    Ok((key, call, response))
}

// Dropping the command future kills the Docker client, not the container.
// The durable per-command label also works across a provider restart.
pub(super) async fn cleanup(s: &Value) -> Result<()> {
    for key in array(&s["effects"]["unresolvedCallIds"])
        .iter()
        .filter_map(Value::as_str)
    {
        if key.starts_with("w_") {
            docker::cleanup(&digest(key)).await?;
        }
    }
    Ok(())
}
