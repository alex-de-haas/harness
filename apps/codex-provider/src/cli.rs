//! Resolve the same executable for the startup probe and all native sessions.
use crate::{Problem, Result};
use axum::http::StatusCode;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

pub(crate) fn binary(codex: &Path) -> Result<PathBuf> {
    if codex.is_absolute() && codex.is_file() {
        return Ok(codex.to_owned());
    }
    if codex == Path::new("codex") || codex == Path::new("codex.exe") {
        let name = if cfg!(windows) { "codex.exe" } else { "codex" };
        if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths).filter(|p| p.is_absolute()) {
                let executable = dir.join(name);
                if executable.is_file() {
                    return Ok(executable);
                }
                #[cfg(all(windows, target_arch = "x86_64"))]
                {
                    // The Windows npm shim is a .cmd file. Launch the binary
                    // directly rather than invoking a shell with arguments.
                    let executable = dir.join("node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe");
                    if executable.is_file() {
                        return Ok(executable);
                    }
                }
            }
        }
    }
    Err(Problem(
        StatusCode::SERVICE_UNAVAILABLE,
        "codex_not_found",
        "Codex CLI не найден. Укажите полный путь к исполняемому файлу в HAAS_CODEX_BIN или добавьте Codex в PATH службы.",
    ))
}

const BROKEN: Problem = Problem(
    StatusCode::SERVICE_UNAVAILABLE,
    "codex_unavailable",
    "Не удалось выполнить codex --version. Проверьте путь HAAS_CODEX_BIN и права службы на запуск Codex CLI.",
);
const TIMEOUT: Problem = Problem(
    StatusCode::SERVICE_UNAVAILABLE,
    "codex_timeout",
    "Истекло время ожидания codex --version. Проверьте установку Codex CLI.",
);

struct ProbeHome(PathBuf);

impl Drop for ProbeHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) async fn check(codex: &Path, data: &Path, limit: Duration) -> Result<PathBuf> {
    let executable = binary(codex)?;
    let path = data.join(format!(".cli-check-{}", uuid::Uuid::new_v4()));
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let mut builder = builder;
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&path).map_err(|_| {
        Problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "codex_probe_directory",
            "Не удалось создать временный каталог для проверки Codex CLI.",
        )
    })?;
    let home = ProbeHome(path);
    let mut cmd = Command::new(&executable);
    cmd.env_clear();
    for key in ["PATH", "SystemRoot", "WINDIR", "PATHEXT"] {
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
        "TMP",
        "TEMP",
        "TMPDIR",
    ] {
        cmd.env(key, &home.0);
    }
    #[cfg(windows)]
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    let mut child = cmd
        .current_dir(&home.0)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| BROKEN)?;
    // Neither log arbitrary executable output nor buffer an unbounded stream.
    let result = timeout(limit, async {
        let mut bytes = vec![];
        child
            .stdout
            .take()
            .ok_or(BROKEN)?
            .take(1024)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| BROKEN)?;
        let mut fields = std::str::from_utf8(&bytes)
            .map_err(|_| BROKEN)?
            .split_whitespace();
        if bytes.len() == 1024
            || !matches!(fields.next(), Some("codex-cli" | "codex"))
            || !fields
                .next()
                .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
            || !child.wait().await.map_err(|_| BROKEN)?.success()
        {
            return Err(BROKEN);
        }
        Ok(())
    })
    .await
    .unwrap_or(Err(TIMEOUT));
    if let Err(problem) = result {
        // Wait for the process to release its private directory on Windows.
        let _ = timeout(Duration::from_secs(1), child.kill()).await;
        return Err(problem);
    }
    Ok(executable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_override_never_falls_back_to_path() {
        let data = tempfile::tempdir().unwrap();
        let absent = data.path().join("missing");
        let err = check(&absent, data.path(), Duration::from_secs(1))
            .await
            .unwrap_err();
        assert_eq!(err.1, "codex_not_found");
        assert_eq!(fs::read_dir(data.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    async fn fixture(script: &str, limit: Duration) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        fs::create_dir(&data).unwrap();
        let cli = root.path().join("test-codex");
        fs::write(&cli, format!("#!/bin/sh\nset -eu\n{script}\n")).unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        let result = check(&cli, &data, limit).await;
        assert_eq!(fs::read_dir(data).unwrap().count(), 0);
        assert_eq!(result?, cli);
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn checks_only_the_local_version_in_a_private_home() {
        fixture(
            r#"test "$#" -eq 1
test "$1" = "--version"
test "$HOME" = "$CODEX_HOME"
test "$USERPROFILE" = "$CODEX_HOME"
test "$PWD" -ef "$CODEX_HOME"
test -z "${OPENAI_API_KEY+x}${HOSTY_APP_SERVICE_TOKEN+x}"
: > "$CODEX_HOME/probe"
echo 'codex-cli 0.177.3'"#,
            Duration::from_secs(4),
        )
        .await
        .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn refuses_failure_or_an_unrelated_program() {
        for script in ["echo 'codex-cli 0.177.3'; exit 1", "echo 'other 1.0'"] {
            let err = fixture(script, Duration::from_secs(4)).await.unwrap_err();
            assert_eq!(err.1, "codex_unavailable");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn terminates_a_stalled_check() {
        let err = fixture("exec /bin/sleep 30", Duration::from_millis(100))
            .await
            .unwrap_err();
        assert_eq!(err.1, "codex_timeout");
    }
}
