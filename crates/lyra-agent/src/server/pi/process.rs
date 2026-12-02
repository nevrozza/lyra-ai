//! Child process, RPC framing and bounded pipe teardown for one Pi run.
use std::{io, process::ExitStatus, time::Duration};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
};

// Pipe pumps belong to a Pi run. Do not leave them detached when a run is
// cancelled, times out during startup, or returns an early RPC error.
pub(super) struct ScopedIo<T>(tokio::task::JoinHandle<T>);

impl<T> ScopedIo<T> {
    pub(super) fn new(handle: tokio::task::JoinHandle<T>) -> Self { Self(handle) }

    pub(super) async fn wait(&mut self) -> Result<T, tokio::task::JoinError> {
        (&mut self.0).await
    }

    async fn join(mut self) -> Result<T, tokio::task::JoinError> {
        self.wait().await
    }
}

impl<T> Drop for ScopedIo<T> {
    fn drop(&mut self) { self.0.abort(); }
}

pub(super) struct Process {
    // Option allows Unix MCP teardown to take ownership of the child.
    child: Option<Child>,
    #[cfg(windows)]
    _mcp_tree: Option<lyra_workspace::process_tree::Tree>,
    #[cfg(unix)]
    mcp_enabled: bool,
    protected: bool,
    stdin: Option<ChildStdin>,
    input: Option<ScopedIo<io::Result<()>>>,
    diagnostics: Option<ScopedIo<String>>,
    lines: BufReader<ChildStdout>,
    startup_deadline: tokio::time::Instant,
}

impl Process {
    pub(super) fn new(mut child: Child, mcp_enabled: bool, protected: bool, rpc: bool, prompt: &str) -> Result<Self, String> {
        #[cfg(windows)]
        let mcp_tree = mcp_enabled.then(|| lyra_workspace::process_tree::Tree::attach(&child))
            .transpose().map_err(|error| format!("Could not supervise Pi MCP subprocesses: {error}"))?;
        let mut stdin = child.stdin.take();
        let input = if rpc {
            None
        } else {
            let mut pipe = stdin.take().expect("piped stdin");
            let prompt = prompt.to_owned();
            Some(ScopedIo::new(tokio::spawn(async move {
                pipe.write_all(prompt.as_bytes()).await
            })))
        };
        let stderr = child.stderr.take().expect("piped stderr");
        let diagnostics = ScopedIo::new(tokio::spawn(collect_diagnostics(stderr)));
        let lines = BufReader::new(child.stdout.take().expect("piped stdout"));
        let startup_deadline = tokio::time::Instant::now() + Duration::from_secs(if protected { 90 } else { 20 });
        Ok(Self {
            child: Some(child),
            #[cfg(windows)]
            _mcp_tree: mcp_tree,
            #[cfg(unix)]
            mcp_enabled,
            protected, stdin, input, diagnostics: Some(diagnostics), lines, startup_deadline,
        })
    }

    pub(super) fn stdin(&mut self) -> &mut ChildStdin {
        self.stdin.as_mut().expect("Pi RPC input")
    }

    pub(super) async fn next_event(&mut self, ready: bool) -> Result<Option<Value>, String> {
        let frame_limit = if self.protected { 80 * 1024 * 1024 } else { usize::MAX };
        loop {
            let line = if ready {
                next_pi_line(&mut self.lines, frame_limit).await
            } else {
                tokio::time::timeout_at(self.startup_deadline, next_pi_line(&mut self.lines, frame_limit)).await
                    .map_err(|_| "Pi command extension did not start. Check that Pi supports RPC extensions.")?
            }.map_err(|error| format!("Could not read Pi output: {error}"))?;
            let Some(line) = line else { return Ok(None); };
            if let Ok(event) = serde_json::from_str(&line) { return Ok(Some(event)); }
        }
    }

    // Early transport errors must stop the confined child before its staged
    // history can be read. No retry or new prompt is sent.
    pub(super) async fn terminate_protected(&mut self) -> Result<(), String> {
        if !self.protected { return Err("Expected protected Pi process".into()); }
        drop(self.stdin.take());
        let child = self.child.as_mut().expect("Pi child");
        if child.try_wait().map_err(|error| error.to_string())?.is_some() { return Ok(()); }
        child.start_kill().map_err(|error| format!("Protected Pi termination failed: {error}"))?;
        tokio::time::timeout(Duration::from_secs(5), child.wait()).await
            .map_err(|_| "Protected Pi termination could not be confirmed".to_owned())?
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    // EOF is not proof of process exit. Bound protected teardown, not generation.
    // The caller may import protected history only after this succeeds.
    pub(super) async fn wait(&mut self) -> Result<ExitStatus, String> {
        let child = self.child.as_mut().expect("Pi child");
        if !self.protected {
            return child.wait().await.map_err(|error| error.to_string());
        }
        drop(self.stdin.take());
        match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
            Ok(status) => status.map_err(|error| error.to_string()),
            Err(_) => {
                child.start_kill().map_err(|error| format!("Protected Pi teardown failed: {error}"))?;
                match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
                    Ok(Ok(_)) => Err("Protected Pi did not exit after stdout EOF and was terminated; inspect task state before retrying".into()),
                    Ok(Err(error)) => Err(format!("Protected Pi termination wait failed: {error}")),
                    Err(_) => Err("Protected Pi termination could not be confirmed; inspect local process and task state before retrying".into()),
                }
            }
        }
    }

    // Run after process exit and protected history import. Preserve the
    // distinction between a transport/startup error and a model outcome.
    pub(super) async fn finish_io(&mut self, status: ExitStatus, ready: bool, last_error: &mut Option<String>) -> Result<(), String> {
        let diagnostics = self.diagnostics.take().expect("Pi diagnostics");
        let diagnostics = if self.protected {
            tokio::time::timeout(Duration::from_secs(5), diagnostics.join()).await
                .map_err(|_| "Protected Pi stderr did not close after process exit")?
                .unwrap_or_default()
        } else {
            diagnostics.join().await.unwrap_or_default()
        };
        if !ready {
            return Err(format!("Pi command extension did not start: {}", diagnostics.trim()));
        }
        if status.success() && last_error.is_none() {
            if let Some(input) = self.input.take() {
                input.join().await.map_err(|error| error.to_string())?
                    .map_err(|error| format!("Could not send task to Pi: {error}"))?;
            }
        } else {
            let reason = last_error.as_deref().filter(|text| !text.is_empty()).unwrap_or(diagnostics.trim());
            *last_error = Some(if reason.is_empty() { format!("Pi exited with {status}") } else { format!("Pi: {reason}") });
        }
        Ok(())
    }
}

#[cfg(unix)]
impl Drop for Process {
    fn drop(&mut self) {
        if !self.mcp_enabled { return; }
        if let Some(mut child) = self.child.take()
            && let Some(pid) = child.id()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            // Pi handles SIGTERM in RPC mode and closes its MCP connections.
            // Its stdio servers may be in process groups of their own.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM); }
            runtime.spawn(async move {
                if tokio::time::timeout(Duration::from_secs(3), child.wait()).await.is_err() {
                    let _ = child.kill().await;
                }
            });
        }
    }
}

pub(super) async fn rpc_send(stdin: &mut ChildStdin, value: Value) -> Result<(), String> {
    stdin.write_all(format!("{value}\n").as_bytes()).await
        .map_err(|error| format!("Could not send RPC message to Pi: {error}"))
}

pub(super) async fn rpc_reply(stdin: &mut ChildStdin, id: &str, result: Value) -> Result<(), String> {
    rpc_send(stdin, json!({"type": "extension_ui_response", "id": id, "value": result.to_string()})).await
}

async fn next_pi_line(reader: &mut (impl tokio::io::AsyncBufRead + Unpin), limit: usize) -> io::Result<Option<String>> {
    let mut frame = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() { break; }
        let end = available.iter().position(|byte| *byte == b'\n');
        let count = end.map_or(available.len(), |index| index + 1);
        if frame.len().saturating_add(count) > limit {
            return Err(io::Error::other("Pi RPC frame exceeds transport limit"));
        }
        frame.extend_from_slice(&available[..count]);
        reader.consume(count);
        if end.is_some() { break; }
    }
    if frame.is_empty() { return Ok(None); }
    if frame.last() == Some(&b'\n') { frame.pop(); }
    if frame.last() == Some(&b'\r') { frame.pop(); }
    String::from_utf8(frame).map(Some).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

async fn collect_diagnostics(mut stderr: tokio::process::ChildStderr) -> String {
    // Drain in bounded chunks even if a worker emits a huge unterminated line.
    let mut tail = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(count) = stderr.read(&mut chunk).await {
        if count == 0 { break; }
        tail.extend_from_slice(&chunk[..count]);
        let remove = tail.len().saturating_sub(4800);
        tail.drain(..remove);
    }
    let text = String::from_utf8_lossy(&tail);
    text[text.ceil_char_boundary(text.len().saturating_sub(1200))..].trim().to_owned()
}

