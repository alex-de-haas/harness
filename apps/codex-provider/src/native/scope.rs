//! One native app-server and its helpers. In Rpc, drop Scope before Child
//! and close it before calling wait/try_wait on Child (see Unix below).
use crate::{Problem, Result};
use axum::http::StatusCode;
use tokio::{
    process::{Child, Command},
    time::{Duration, Instant, sleep},
};

const FAILED: Problem = Problem(
    StatusCode::SERVICE_UNAVAILABLE,
    "codex_process_scope",
    "Не удалось создать или закрыть группу процессов Codex CLI.",
);
const GRACE: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(20);

#[cfg(unix)]
pub(super) struct Scope(libc::pid_t);

#[cfg(unix)]
impl Scope {
    pub(super) fn configure(cmd: &mut Command) {
        // SAFETY: setsid is async-signal-safe. A private session creates a
        // fresh group and prevents unrelated peers from joining that group.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    pub(super) fn attach(child: &Child) -> Result<Self> {
        let pid = child.id().ok_or(FAILED)? as libc::pid_t;
        // SAFETY: query only. Never signal our own or a shared parent group.
        if pid <= 1 || unsafe { libc::getpgid(pid) } != pid {
            return Err(FAILED);
        }
        Ok(Self(pid))
    }

    fn exited(&self) -> Result<bool> {
        // SAFETY: WNOWAIT leaves the leader unreaped and its PID reserved,
        // even when it exits before the last helper. ECHILD fails closed.
        unsafe {
            let mut info = std::mem::zeroed::<libc::siginfo_t>();
            loop {
                let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
                if libc::waitid(libc::P_PID, self.0 as libc::id_t, &mut info, flags) == 0 {
                    return Ok(info.si_pid() == self.0);
                }
                if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                    return Err(FAILED);
                }
            }
        }
    }

    fn terminate(&mut self) -> Result<()> {
        if self.0 == 0 {
            return Ok(());
        }
        self.exited()?;
        // SAFETY: only the verified group whose unreaped leader Rpc owns.
        // Do not wait for killpg(..., 0) to fail: zombies may outlive us.
        // A process that created another group is outside this guarantee.
        if unsafe { libc::killpg(self.0, libc::SIGKILL) } != 0 {
            let code = std::io::Error::last_os_error().raw_os_error();
            // Darwin excludes zombies when signalling a process group and
            // reports EPERM if none are live. Rpc::close verifies disappearance
            // after reaping the leader, including this ambiguous case.
            let empty_candidate =
                cfg!(target_os = "macos") && code == Some(libc::EPERM) && self.exited()?;
            if code != Some(libc::ESRCH) && !empty_candidate {
                return Err(FAILED);
            }
        }
        self.0 = 0;
        Ok(())
    }

    pub(super) async fn close(mut self) -> Result<()> {
        let deadline = Instant::now() + GRACE;
        while !self.exited()? && Instant::now() < deadline {
            sleep(POLL).await;
        }
        self.terminate()
    }
}

#[cfg(target_os = "macos")]
pub(super) async fn verify_closed(pid: u32) -> Result<()> {
    let deadline = Instant::now() + GRACE;
    if pid <= 1 || pid > i32::MAX as u32 {
        return Err(FAILED);
    }
    loop {
        // SAFETY: query only. After wait(), the ID may be recycled.
        if unsafe { libc::kill(-(pid as i32), 0) } == -1
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(FAILED);
        }
        sleep(POLL).await;
    }
}

#[cfg(unix)]
impl Drop for Scope {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
#[cfg(windows)]
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};

// The sole, non-inheritable handle closes on Drop, including cancellation.
#[cfg(windows)]
pub(super) struct Scope(OwnedHandle);

#[cfg(windows)]
impl Scope {
    pub(super) fn configure(_cmd: &mut Command) {}

    pub(super) fn attach(child: &Child) -> Result<Self> {
        let process = child.raw_handle().ok_or(FAILED)?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: unnamed, non-inheritable job. The child handle is borrowed
        // until assignment, before the app-server receives initialize.
        unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if raw.is_null() {
                return Err(FAILED);
            }
            let job = OwnedHandle::from_raw_handle(raw);
            if SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            ) == 0
                || AssignProcessToJobObject(raw, process) == 0
            {
                return Err(FAILED);
            }
            Ok(Self(job))
        }
    }

    fn empty(&self) -> Result<bool> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: the live job handle and the output buffer match the class.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                std::ptr::from_mut(&mut info).cast(),
                std::mem::size_of_val(&info) as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(FAILED);
        }
        Ok(info.ActiveProcesses == 0)
    }

    async fn drained(&self) -> Result<bool> {
        let deadline = Instant::now() + GRACE;
        while !self.empty()? {
            if Instant::now() >= deadline {
                return Ok(false);
            }
            sleep(POLL).await;
        }
        Ok(true)
    }

    pub(super) async fn close(self) -> Result<()> {
        // SAFETY: only this RPC owns the job. Verify the entire job,
        // since app-server can exit while native tools are running.
        if !self.drained().await?
            && (unsafe { TerminateJobObject(self.0.as_raw_handle(), 137) } == 0
                || !self.drained().await?)
        {
            return Err(FAILED);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, process::Stdio};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn closes_helpers_on_shutdown_and_cancellation() {
        const ROLE: &str = "HAAS_TEST_RPC_SCOPE_ROLE";
        const TEST: &str = "native::scope::tests::closes_helpers_on_shutdown_and_cancellation";
        let exe = std::env::current_exe().unwrap();
        let args = ["--exact", TEST, "--nocapture"];
        match std::env::var(ROLE).as_deref() {
            Ok("server") => {
                // Like initialize, the handshake happens only after attachment.
                let mut input = String::new();
                std::io::stdin().read_line(&mut input).unwrap();
                assert_eq!(input, "start\n");
                std::process::Command::new(exe)
                    .args(args)
                    .env(ROLE, "helper")
                    .status()
                    .unwrap();
                return;
            }
            Ok("helper") => {
                println!("helper ready");
                std::io::stdout().flush().unwrap();
                sleep(Duration::from_secs(15)).await;
                return;
            }
            _ => {}
        }
        for cancel in [false, true] {
            let mut cmd = Command::new(&exe);
            cmd.args(args)
                .env(ROLE, "server")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true);
            Scope::configure(&mut cmd);
            let mut child = cmd.spawn().unwrap();
            let scope = Scope::attach(&child).unwrap();
            tokio::time::timeout(Duration::from_secs(6), async {
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(b"start\n")
                    .await
                    .unwrap();
                let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
                while !lines
                    .next_line()
                    .await
                    .unwrap()
                    .unwrap()
                    .contains("helper ready")
                {}
                if cancel {
                    drop(scope);
                } else {
                    scope.close().await.unwrap();
                }
                // KILL_ON_JOB_CLOSE may report exit code 0 on Windows.
                // Bounded completion and EOF prove that both processes stopped.
                let status = child.wait().await.unwrap();
                if !cfg!(windows) || !cancel {
                    assert!(!status.success());
                }
                // The helper inherits the pipe. Killing only the parent
                // would leave this read blocked until the helper exits.
                while lines.next_line().await.unwrap().is_some() {}
            })
            .await
            .unwrap();
        }
    }
}
