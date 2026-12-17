//! Select one installed native Claude Code executable. Never run shell shims.
use crate::{Problem, Result, scope::Scope};
use axum::http::StatusCode;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

const MISSING: Problem = Problem(
    StatusCode::SERVICE_UNAVAILABLE,
    "claude_not_found",
    "Claude Code не найден. Укажите полный путь к исполняемому файлу или добавьте claude в PATH службы.",
);
const INVALID: Problem = Problem(
    StatusCode::SERVICE_UNAVAILABLE,
    "claude_unavailable",
    "Не удалось проверить версию Claude Code. Проверьте путь и права службы.",
);
const SLOW: Problem = Problem(
    StatusCode::SERVICE_UNAVAILABLE,
    "claude_timeout",
    "Истекло время ожидания claude --version.",
);

fn executable(path: &Path) -> bool {
    path.is_absolute()
        && path.is_file()
        && (!cfg!(windows)
            || path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("exe")))
}

fn resolve(path: &Path) -> Result<PathBuf> {
    if executable(path) {
        return Ok(path.to_owned());
    }
    if (path == Path::new("claude") || path == Path::new("claude.exe"))
        && let Some(paths) = std::env::var_os("PATH")
    {
        let name = if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        };
        if let Some(bin) = std::env::split_paths(&paths)
            .map(|p| p.join(name))
            .find(|p| executable(p))
        {
            return Ok(bin);
        }
    }
    Err(MISSING)
}

pub(crate) fn isolated(exe: &Path, home: &Path) -> Result<Command> {
    if !executable(exe) || !home.is_absolute() {
        return Err(MISSING);
    }
    let mut cmd = Command::new(exe);
    cmd.env_clear()
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "OS",
        "LANG",
        "LC_ALL",
        "TZ",
    ] {
        if let Some(v) = std::env::var_os(name) {
            cmd.env(name, v);
        }
    }
    for name in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "CLAUDE_CONFIG_DIR",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "TMP",
        "TEMP",
        "TMPDIR",
    ] {
        cmd.env(name, home);
    }
    for name in [
        "DISABLE_AUTOUPDATER",
        "DISABLE_TELEMETRY",
        "DISABLE_ERROR_REPORTING",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
        "CLAUDE_CODE_SUBPROCESS_ENV_SCRUB",
        "CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY",
        "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
        "CLAUDE_CODE_DISABLE_BACKGROUND_TASKS",
    ] {
        cmd.env(name, "1");
    }
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    Scope::configure(&mut cmd);
    Ok(cmd)
}

pub async fn check(executable: &Path, data: &Path, limit: Duration) -> Result<PathBuf> {
    let exe = resolve(executable)?;
    let dir = data.join(format!(".claude-check-{}", uuid::Uuid::new_v4()));
    let folder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let mut folder = folder;
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(&dir).map_err(|_| INVALID)?;
    let probe = async {
        let mut cmd = isolated(&exe, &dir)?;
        let mut child = cmd
            .current_dir(&dir)
            .arg("--version")
            .spawn()
            .map_err(|_| INVALID)?;
        let scope = Scope::attach(&child)?;
        let mut bytes = vec![];
        child
            .stdout
            .take()
            .ok_or(INVALID)?
            .take(1024)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| INVALID)?;
        #[cfg(target_os = "macos")]
        let pid = child.id().ok_or(INVALID)?;
        scope.close().await?;
        let status = child.wait().await.map_err(|_| INVALID)?;
        #[cfg(target_os = "macos")]
        crate::scope::verify_closed(pid).await?;
        let version = std::str::from_utf8(&bytes).map_err(|_| INVALID)?.trim();
        if !status.success()
            || bytes.len() == 1024
            || !version.strip_suffix(" (Claude Code)").is_some_and(|n| {
                n.split('.').count() >= 3 && n.starts_with(|c: char| c.is_ascii_digit())
            })
        {
            return Err(INVALID);
        }
        Ok(())
    };
    let result = timeout(limit, probe).await.unwrap_or(Err(SLOW));
    let _ = tokio::fs::remove_dir_all(&dir).await;
    result.map(|_| exe)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn missing_override_does_not_use_path() {
        let dir = tempfile::tempdir().unwrap();
        let err = check(
            &dir.path().join("not-installed"),
            dir.path(),
            Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        assert_eq!(err.1, "claude_not_found");
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }
}
