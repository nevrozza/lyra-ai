//! Shared bounded command supervision. Callers must authorize commands before invoking it.
use std::{io, path::Path, process::Stdio, time::Duration};
use serde::{Deserialize, Serialize};
use tokio::{io::{AsyncRead, AsyncReadExt}, sync::watch, time::timeout};
use super::process_tree;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(300);
const OUTPUT_LIMIT: usize = 3500;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Allow,
    Deny,
    Stop,
}

#[derive(Serialize)]
pub struct ResultBody {
    pub status: &'static str,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub output_truncated: bool,
    pub message: Option<String>,
}

impl ResultBody {
    pub fn error(status: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            output_truncated: false,
            message: Some(message.into()),
        }
    }
}

pub async fn execute(
    workspace: &Path,
    script: &str,
    actions: &mut watch::Receiver<Option<Action>>,
) -> io::Result<ResultBody> {
    let mut command = process_tree::shell(script)?;
    command
        .current_dir(workspace)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    supervise(command, Some(script), actions).await
}

pub async fn execute_native(
    data: &Path,
    workspace: &Path,
    script: &str,
    actions: &mut watch::Receiver<Option<Action>>,
    policy: &super::sandbox::Policy,
) -> io::Result<ResultBody> {
    let prepared = super::sandbox::prepare(data, workspace, script, policy)?;
    // The prepared scratch directory remains alive while the child runs.
    let mut prepared = prepared;
    supervise_prepared(&mut prepared.command, None, prepared.start_gate, actions).await
}

pub fn run_native_check(data: &Path, workspace: &Path, script: &str, policy: &super::sandbox::Policy, cancelled: impl Fn() -> bool) -> io::Result<serde_json::Value> {
    let backend = super::sandbox::backend()?;
    // Node serves stdio synchronously. A bounded command uses the same
    // supervisor as the normal terminal, on the workspace device.
    let (stop, mut actions) = watch::channel(None);
    if cancelled() { return Err(io::Error::other("NODE_CANCELLED: command cancelled before execution")); }
    let result = tokio::runtime::Builder::new_current_thread().enable_all().build()?
        .block_on(async {
            let mut prepared = super::sandbox::prepare(data, workspace, script, policy)?;
            // Preparation may take time (e.g. inspection of build trees).
            // Recheck local stop/disconnect immediately before spawning.
            if cancelled() { return Err(io::Error::other("NODE_CANCELLED: command cancelled during preparation")); }
            let execute = supervise_prepared(&mut prepared.command, None, prepared.start_gate, &mut actions);
            let monitor = async {
                loop {
                    if cancelled() { stop.send_replace(Some(Action::Stop)); break; }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            };
            tokio::pin!(execute, monitor);
            tokio::select! {
                result = &mut execute => result,
                () = &mut monitor => execute.await,
            }
        })?;
    drop(stop);
    let mut result = serde_json::to_value(result)?;
    result["backend"] = serde_json::json!(backend);
    result["policy"] = serde_json::json!(if policy.writable() { "output-write" } else { "read-only" });
    result["output_dirs"] = serde_json::json!(policy.output_dirs());
    result["network"] = serde_json::json!(false);
    Ok(result)
}

async fn supervise(
    mut command: tokio::process::Command,
    legacy_script: Option<&str>,
    actions: &mut watch::Receiver<Option<Action>>,
) -> io::Result<ResultBody> {
    supervise_prepared(&mut command, legacy_script, false, actions).await
}

async fn supervise_prepared(
    command: &mut tokio::process::Command,
    legacy_script: Option<&str>,
    start_gate: bool,
    actions: &mut watch::Receiver<Option<Action>>,
) -> io::Result<ResultBody> {
    let mut child = command.spawn()?;
    let tree = process_tree::Tree::attach(&child)?;
    if start_gate {
        let mut stdin = child.stdin.take().ok_or_else(|| io::Error::other("Missing native launcher startup pipe"))?;
        process_tree::release_native_gate(&mut stdin).await?;
        // Bounded checks never grant interactive input.
        drop(stdin);
    } else if let Some(script) = legacy_script {
        process_tree::start(&mut child, script).await?;
    }
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let mut out = Tail::default();
    let mut err = Tail::default();

    let wait = async {
        tokio::select! {
            biased;
            _ = actions.wait_for(|action| matches!(action, Some(Action::Stop))) => Ok(("stopped", None)),
            result = timeout(COMMAND_TIMEOUT, child.wait()) => match result {
                Ok(status) => status.map(|status| ("exited", status.code())),
                Err(_) => Ok(("timeout", None)),
            }
        }
    };
    let ((status, exit_code), drain) = {
        let drain =
            async { tokio::try_join!(out.read(&mut stdout), err.read(&mut stderr)).map(|_| ()) };
        tokio::pin!(wait, drain);
        let (status, drained) = tokio::select! {
            result = &mut wait => (result?, false),
            result = &mut drain => {
                result?;
                (wait.await?, true)
            }
        };
        drop(tree);
        if !drained {
            (
                status,
                timeout(Duration::from_secs(1), drain)
                    .await
                    .is_ok_and(|result| result.is_ok()),
            )
        } else {
            (status, true)
        }
    };
    let message = match status {
        "stopped" => Some("Command stopped by the user".into()),
        "timeout" => Some("Command timed out after 300 seconds".into()),
        _ if exit_code.is_none() => Some("Command terminated without an exit code".into()),
        _ => None,
    };
    let (stdout, stdout_truncated) = out.into_text();
    let (stderr, stderr_truncated) = err.into_text();
    Ok(ResultBody {
        status,
        exit_code,
        stdout,
        stderr,
        output_truncated: stdout_truncated || stderr_truncated || !drain,
        message,
    })
}

#[derive(Default)]
struct Tail {
    bytes: Vec<u8>,
    truncated: bool,
}

impl Tail {
    fn into_text(self) -> (String, bool) {
        let text = String::from_utf8_lossy(&self.bytes);
        let start = text.ceil_char_boundary(text.len().saturating_sub(OUTPUT_LIMIT));
        (text[start..].to_owned(), self.truncated || start != 0)
    }

    async fn read(&mut self, stream: &mut (impl AsyncRead + Unpin)) -> io::Result<()> {
        let mut chunk = [0; 4096];
        loop {
            let count = stream.read(&mut chunk).await?;
            if count == 0 {
                return Ok(());
            }
            self.bytes.extend_from_slice(&chunk[..count]);
            let remove = self.bytes.len().saturating_sub(OUTPUT_LIMIT);
            self.truncated |= remove != 0;
            self.bytes.drain(..remove);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preserves_exit_code_and_bounds_both_output_streams() {
        let (_sender, mut actions) = watch::channel(None);
        let result = execute(
            &std::env::temp_dir(),
            "i=0; while [ \"$i\" -lt 4000 ]; do printf é; i=$((i + 1)); done; printf out; printf err >&2; exit 7",
            &mut actions,
        )
        .await
        .unwrap();
        assert_eq!(result.status, "exited");
        assert_eq!(result.exit_code, Some(7));
        assert!(result.output_truncated);
        assert!(result.stdout.len() <= OUTPUT_LIMIT && result.stdout.ends_with("out"));
        assert_eq!(result.stderr, "err");
    }
}
