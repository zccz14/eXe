//! Process-tree execution with timeout, cancellation, and Windows windowless spawn.
//!
//! Every shell or desktop helper runs in its own process group (Unix) or Job
//! Object (Windows) with `KillOnDrop`. Cancelling or timing out a call kills
//! the entire tree and reaps the child before returning, without blocking the
//! async runtime.
use std::process::{Output, Stdio};
use std::time::Duration;

use anyhow::{Context, Result};
use process_wrap::tokio::{CommandWrap, KillOnDrop};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;

/// Windows `CREATE_NO_WINDOW` flag. A background device owns no console, so
/// console-subsystem children would flash a black window unless asked not to.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Outcome of a failed process invocation, kept distinct so callers map timeout
/// and cancellation onto explicit protocol error codes.
#[derive(Debug)]
pub enum ExecError {
    Cancelled,
    TimedOut(Duration),
    Spawn(anyhow::Error),
    Io(anyhow::Error),
}

impl std::fmt::Display for ExecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExecError::Cancelled => write!(f, "call cancelled by the caller"),
            ExecError::TimedOut(limit) => {
                write!(f, "command exceeded {}s and was killed", limit.as_secs())
            }
            ExecError::Spawn(error) => write!(f, "{error}"),
            ExecError::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ExecError {}

fn wrapped(command: Command) -> CommandWrap {
    let mut command = CommandWrap::from(command);
    command.wrap(KillOnDrop);
    #[cfg(unix)]
    command.wrap(process_wrap::tokio::ProcessGroup::leader());
    #[cfg(windows)]
    {
        // `JobObject` re-applies creation flags from `CreationFlags`, so the
        // windowless flag must travel through `process-wrap` rather than raw
        // `Command::creation_flags`.
        command.wrap(process_wrap::tokio::JobObject);
        command.wrap(process_wrap::tokio::CreationFlags(
            windows::Win32::System::Threading::PROCESS_CREATION_FLAGS(CREATE_NO_WINDOW),
        ));
    }
    command
}

/// Runs `command` to completion with a process tree guard, bounded by `timeout`
/// and interruptible through `cancel`.
pub async fn output(
    mut command: Command,
    timeout: Duration,
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<Output, ExecError> {
    if *cancel.borrow() {
        return Err(ExecError::Cancelled);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut command = wrapped(command);
    let mut child = command
        .spawn()
        .map_err(|error| ExecError::Spawn(anyhow::Error::from(error)))?;
    let mut stdout_pipe = child
        .stdout()
        .take()
        .context("command stdout is not piped")
        .map_err(ExecError::Io)?;
    let mut stderr_pipe = child
        .stderr()
        .take()
        .context("command stderr is not piped")
        .map_err(ExecError::Io)?;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let status = tokio::select! {
        result = tokio::time::timeout(timeout, async {
            tokio::try_join!(
                child.wait(),
                stdout_pipe.read_to_end(&mut stdout),
                stderr_pipe.read_to_end(&mut stderr),
            )
        }) => match result {
            Ok(Ok((status, _, _))) => Ok(status),
            Ok(Err(error)) => Err(ExecError::Io(anyhow::Error::from(error))),
            Err(_) => Err(ExecError::TimedOut(timeout)),
        },
        _ = wait_cancelled(cancel) => Err(ExecError::Cancelled),
    };
    if status.is_err() {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    Ok(Output {
        status: status?,
        stdout,
        stderr,
    })
}

/// Resolves once `cancel` becomes `true`, ignoring a dropped sender so normal
/// execution without a cancel handle stays alive.
pub async fn wait_cancelled(cancel: &mut watch::Receiver<bool>) {
    if *cancel.borrow() {
        return;
    }
    while cancel.changed().await.is_ok() {
        if *cancel.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

/// Returns `Err` if `cancel` is already set.
pub fn ensure_not_cancelled(cancel: &watch::Receiver<bool>) -> Result<()> {
    if *cancel.borrow() {
        anyhow::bail!("call cancelled by the caller");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sysinfo::{Pid, ProcessStatus, System};

    #[cfg(windows)]
    #[test]
    fn windows_tool_children_ask_for_a_windowless_console() {
        let command = wrapped(Command::new("cmd"));
        let flags = command
            .get_wrap::<process_wrap::tokio::CreationFlags>()
            .expect("tool children must register CreationFlags next to JobObject");
        assert_ne!(flags.0 .0 & CREATE_NO_WINDOW, 0);
    }

    #[test]
    #[ignore]
    #[allow(clippy::zombie_processes)]
    fn process_tree_fixture() {
        let root = std::env::var("EXE_TEST_TREE_ROOT").unwrap();
        let depth: u32 = std::env::var("EXE_TEST_TREE_DEPTH")
            .unwrap()
            .parse()
            .unwrap();
        std::fs::write(
            format!("{root}/{depth}.pid"),
            std::process::id().to_string(),
        )
        .unwrap();
        if depth < 2 {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "process::tests::process_tree_fixture",
                    "--ignored",
                    "--nocapture",
                ])
                .env("EXE_TEST_TREE_DEPTH", (depth + 1).to_string())
                .spawn()
                .unwrap();
            if depth == 0 && std::env::var_os("EXE_TEST_PARENT_EXITS").is_some() {
                return;
            }
            child.wait().unwrap();
        } else {
            std::thread::sleep(Duration::from_secs(30));
        }
    }

    async fn wait_pids_gone(pids: &[Pid]) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let system = System::new_all();
                if pids.iter().all(|pid| {
                    system
                        .process(*pid)
                        .is_none_or(|p| p.status() == ProcessStatus::Zombie)
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("process tree left a running descendant behind");
    }

    #[tokio::test]
    async fn timeout_terminates_descendants_even_after_parent_exit() {
        let root = tempfile::tempdir().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "process::tests::process_tree_fixture",
                "--ignored",
                "--nocapture",
            ])
            .env("EXE_TEST_TREE_ROOT", root.path())
            .env("EXE_TEST_TREE_DEPTH", "0")
            .env("EXE_TEST_PARENT_EXITS", "1");
        let (_tx, mut rx) = watch::channel(false);
        let error = output(command, Duration::from_secs(2), &mut rx)
            .await
            .unwrap_err();
        assert!(matches!(error, ExecError::TimedOut(_)), "{error}");
        let pids: Vec<_> = (0..3)
            .map(|depth| {
                let pid =
                    std::fs::read_to_string(root.path().join(format!("{depth}.pid"))).unwrap();
                Pid::from_u32(pid.parse().unwrap())
            })
            .collect();
        wait_pids_gone(&pids).await;
    }

    #[tokio::test]
    async fn cancellation_terminates_shell_and_descendants() {
        let root = tempfile::tempdir().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "process::tests::process_tree_fixture",
                "--ignored",
                "--nocapture",
            ])
            .env("EXE_TEST_TREE_ROOT", root.path())
            .env("EXE_TEST_TREE_DEPTH", "0");
        let (tx, mut rx) = watch::channel(false);
        let running =
            tokio::spawn(async move { output(command, Duration::from_secs(60), &mut rx).await });
        let pids: Vec<Pid> = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let pids: Vec<_> = (0..3)
                    .filter_map(|depth| {
                        std::fs::read_to_string(root.path().join(format!("{depth}.pid")))
                            .ok()
                            .and_then(|pid| pid.parse().ok())
                            .map(Pid::from_u32)
                    })
                    .collect();
                if pids.len() == 3 {
                    break pids;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("process tree did not start");
        tx.send(true).unwrap();
        let error = running.await.unwrap().unwrap_err();
        assert!(matches!(error, ExecError::Cancelled), "{error}");
        wait_pids_gone(&pids).await;
    }
}
