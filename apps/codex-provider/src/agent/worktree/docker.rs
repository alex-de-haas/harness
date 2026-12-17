use super::*;
use std::process::Stdio;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

const IMAGE: &str = "node@sha256:2eff7bfe375e165896a9398f15ec98647a1882909c9fb31fca16dd3e1dfe3624";
const LABEL: &str = "haas.codex-provider.command";
const OUTPUT: usize = 64 * 1024;
const CONTROL: Duration = Duration::from_secs(12);

fn client() -> Result<Command> {
    let paths = std::env::var_os("PATH").ok_or(UNSUPPORTED)?;
    let exe = if cfg!(windows) {
        "docker.exe"
    } else {
        "docker"
    };
    let bin = std::env::split_paths(&paths)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(exe))
        .find(|p| p.is_file())
        .ok_or(UNSUPPORTED)?;
    let mut cmd = Command::new(bin);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd.env_clear().kill_on_drop(true).stdin(Stdio::null());
    for key in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "HOME",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.args(["--context", "default"]);
    Ok(cmd)
}

fn mount(path: &Path) -> Result<&str> {
    let text = path.to_str().ok_or(DENIED)?;
    if !path.is_absolute() || text.contains([',', '"', '\n', '\r', '\0']) {
        return Err(DENIED);
    }
    Ok(text)
}

async fn configure(cmd: &mut Command, root: &Path, mask: &Path, label: &str) -> Result<()> {
    if bridge::local_path(&tokio::fs::canonicalize(root).await?)? != root
        || !tokio::fs::symlink_metadata(root.join(".git"))
            .await?
            .is_file()
        || !tokio::fs::symlink_metadata(mask).await?.is_file()
    {
        return Err(DENIED);
    }
    cmd.args([
        "create",
        "-i",
        "--pull=never",
        "--init",
        "--network=none",
        "--log-driver=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--pids-limit=256",
        "--memory=2g",
        "--cpus=2",
        "--tmpfs",
        "/tmp:rw,nosuid,nodev,size=256m",
        "--workdir=/workspace",
        "--env",
        "HOME=/tmp",
        "--label",
        &format!("{LABEL}={label}"),
        "--mount",
        &format!(
            "type=bind,src={},dst=/workspace,bind-recursive=disabled",
            mount(root)?
        ),
        "--mount",
        &format!(
            "type=bind,src={},dst=/workspace/.git,readonly",
            mount(mask)?
        ),
    ]);
    // Override proxy variables automatically injected by the Docker client.
    for proxy in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "FTP_PROXY",
        "NO_PROXY",
        "ALL_PROXY",
    ] {
        cmd.args([
            "--env",
            &format!("{proxy}="),
            "--env",
            &format!("{}=", proxy.to_ascii_lowercase()),
        ]);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let info = tokio::fs::metadata(root).await?;
        cmd.args(["--user", &format!("{}:{}", info.uid(), info.gid())]);
    }
    cmd.args([
        IMAGE,
        "timeout",
        "--kill-after=3s",
        "100s",
        "/bin/bash",
        "--noprofile",
        "--norc",
        "-s",
    ]);
    Ok(())
}

async fn control(cmd: &mut Command) -> Result<String> {
    let out = timeout(CONTROL, cmd.output())
        .await
        .map_err(|_| CONFLICT)??;
    if !out.status.success() {
        return Err(CONFLICT);
    }
    Ok(String::from_utf8(out.stdout)
        .map_err(|_| CONFLICT)?
        .trim()
        .to_owned())
}

fn container_id(value: &str) -> Result<&str> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(CONFLICT);
    }
    Ok(value)
}

pub(super) async fn cleanup(label: &str) -> Result<()> {
    let ids = control(client()?.args([
        "ps",
        "-aq",
        "--no-trunc",
        "--filter",
        &format!("label={LABEL}={label}"),
    ]))
    .await?;
    for value in ids.lines() {
        control(client()?.args(["rm", "-f", container_id(value)?])).await?;
    }
    Ok(())
}

// Keep draining both pipes even after the visible output limit.
async fn drain(mut stream: impl AsyncRead + Unpin) -> std::io::Result<String> {
    let mut retained = Vec::new();
    let mut buf = [0; 8192];
    let mut truncated = false;
    loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let keep = n.min(OUTPUT - retained.len());
        retained.extend_from_slice(&buf[..keep]);
        truncated |= keep < n;
    }
    let mut text = String::from_utf8_lossy(&retained).into_owned();
    if truncated {
        text.push_str("\n[output truncated]");
    }
    Ok(text)
}

async fn start(id: &str, script: &str) -> Result<(i32, String)> {
    let mut child = client()?
        .args(["start", "-ai", id])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().ok_or(CONFLICT)?;
    let stdout = child.stdout.take().ok_or(CONFLICT)?;
    let stderr = child.stderr.take().ok_or(CONFLICT)?;
    let write = async move {
        input.write_all(script.as_bytes()).await?;
        input.shutdown().await
    };
    let (_, mut text, errors, status) =
        tokio::try_join!(write, drain(stdout), drain(stderr), child.wait())?;
    let exit = status.code().ok_or(CONFLICT)?;
    // Losing the Docker connection is not a script failure. Never retry
    // or clear the intent until the daemon confirms the actual exit.
    let state = control(client()?.args([
        "inspect",
        "--format",
        "{{.State.Status}} {{.State.ExitCode}}",
        id,
    ]))
    .await?;
    if state != format!("exited {exit}") {
        return Err(CONFLICT);
    }
    if !errors.is_empty() {
        text.push_str("\n[stderr]\n");
        text.push_str(&errors);
    }
    Ok((exit, text))
}

pub(super) async fn run(
    root: &Path,
    mask: &Path,
    label: &str,
    script: &str,
) -> Result<std::result::Result<String, String>> {
    // Create first. No command can run until start, and the script is
    // never an argument to a host process.
    let Ok(mut cmd) = client() else {
        return Ok(Err(
            "Local Docker CLI is unavailable. No command ran.".into()
        ));
    };
    if configure(&mut cmd, root, mask, label).await.is_err() {
        return Ok(Err(
            "The worktree cannot be safely mounted. No command ran.".into(),
        ));
    }
    let Ok(raw) = control(&mut cmd).await else {
        // The daemon may have created the stopped container even if the
        // client timed out before it received the id. Never start it.
        let _ = cleanup(label).await;
        return Ok(Err(format!(
            "Cannot create the isolated worktree container. Check local Docker and the preloaded image {IMAGE}. No command ran."
        )));
    };
    let id = container_id(&raw)?;
    let (exit, output) = timeout(Duration::from_secs(120), start(id, script))
        .await
        .map_err(|_| CONFLICT)??;
    control(client()?.args(["rm", id])).await?;
    Ok(if exit == 0 {
        Ok(output)
    } else {
        Err(format!("Exit code {exit}\n{output}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn only_reviewed_tree_and_readonly_git_mask_are_mounted() {
        let temp = tempfile::tempdir().unwrap();
        let base = bridge::local_path(&temp.path().canonicalize().unwrap()).unwrap();
        let tree = base.join("project one");
        let mask = base.join("git-mask");
        std::fs::create_dir(&tree).unwrap();
        std::fs::write(&mask, "").unwrap();
        let mut cmd = Command::new("docker");
        assert!(configure(&mut cmd, &tree, &mask, "test").await.is_err());
        std::fs::write(tree.join(".git"), "gitdir: ../outside").unwrap();
        configure(&mut cmd, &tree, &mask, "test").await.unwrap();
        let args: Vec<_> = cmd
            .as_std()
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect();
        let mounts: Vec<_> = args
            .windows(2)
            .filter(|pair| pair[0] == "--mount")
            .map(|pair| pair[1])
            .collect();
        assert_eq!(
            mounts,
            [
                format!(
                    "type=bind,src={},dst=/workspace,bind-recursive=disabled",
                    tree.display()
                ),
                format!(
                    "type=bind,src={},dst=/workspace/.git,readonly",
                    mask.display()
                )
            ]
        );
        for flag in [
            IMAGE,
            "--pull=never",
            "--network=none",
            "--read-only",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--log-driver=none",
        ] {
            assert!(args.contains(&flag));
        }
        assert!(mount(&base.join("bad,dst=/outside")).is_err());
        assert!(mount(Path::new("../relative")).is_err());
        assert!(container_id("--help").is_err());
        assert!(container_id(&"0".repeat(12)).is_err());
    }

    #[tokio::test]
    async fn consumes_large_pipes_with_bounded_retention() {
        let source = vec![b'x'; OUTPUT * 3];
        let mut reader = &source[..];
        let retained = drain(&mut reader).await.unwrap();
        assert!(reader.is_empty());
        assert_eq!(
            retained,
            format!("{}\n[output truncated]", "x".repeat(OUTPUT))
        );
    }
}
