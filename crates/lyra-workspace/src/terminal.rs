//! Session-scoped native terminal supervision. This is a runtime primitive,
//! not an authorization boundary: the Client must authorize every launch,
//! stdin grant and session operation, and revoke the runtime with its lease.
//! No unrestricted shell fallback is provided.
use std::{
    collections::BTreeMap, fs, io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use serde::Serialize;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    process::{Child, ChildStdin, Command},
    sync::{mpsc, watch},
    task::JoinHandle,
};
use crate::{process_tree, sandbox};

const MAX_SESSIONS: usize = 16;
const LOG_LIMIT: u64 = 64 * 1024 * 1024;
const READ_LIMIT: usize = 16 * 1024;
const INPUT_LIMIT: usize = 4096;
const MAX_TIMEOUT: Duration = Duration::from_secs(3600);

fn invalid(message: &str) -> io::Error { io::Error::other(message) }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status { Running, Exited, Stopped, TimedOut, IoError }

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stream { Stdout, Stderr }

impl Stream {
    fn file(self) -> &'static str {
        match self { Self::Stdout => "stdout.log", Self::Stderr => "stderr.log" }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct LogState {
    pub bytes: u64,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub id: u64,
    pub status: Status,
    pub exit_code: Option<i32>,
    pub stdout: LogState,
    pub stderr: LogState,
    pub error: Option<String>,
    pub stdin_allowed: bool,
}

impl Snapshot {
    fn log(&self, stream: Stream) -> &LogState {
        match stream { Stream::Stdout => &self.stdout, Stream::Stderr => &self.stderr }
    }
    fn log_mut(&mut self, stream: Stream) -> &mut LogState {
        match stream { Stream::Stdout => &mut self.stdout, Stream::Stderr => &mut self.stderr }
    }
}

#[derive(Debug, Serialize)]
pub struct LogPage {
    pub offset: u64,
    pub next_offset: u64,
    pub text: String,
    pub more: bool,
    pub truncated: bool,
}

struct Session {
    state: Arc<Mutex<Snapshot>>,
    logs: Arc<tempfile::TempDir>,
    stop: watch::Sender<bool>,
    stdin: Option<mpsc::Sender<Option<Vec<u8>>>>,
    worker: JoinHandle<()>,
    #[cfg(any(target_os="linux",target_os="macos"))]
    publication:Option<crate::terminal_port::Endpoint>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.send_replace(true);
        // Dropping the worker future releases its process-tree guard.
        self.worker.abort();
    }
}

/// One instance per authorized Client run, never shared across projects or
/// callers. IDs are local to this instance. Logs live until forget/drop.
pub struct Runtime {
    data: PathBuf,
    workspace: PathBuf,
    sessions: BTreeMap<u64, Session>,
    next_id: u64,
}

impl Runtime {
    pub fn new(data: &Path, workspace: &Path) -> io::Result<Self> {
        let workspace = workspace.canonicalize()?;
        let data = data.canonicalize()?;
        if !workspace.is_dir() || !data.is_dir()
            || crate::paths_overlap(&crate::path_key(&workspace), &crate::path_key(&data))
        {
            return Err(invalid("Terminal workspace overlaps private runtime data"));
        }
        Ok(Self { data, workspace, sessions: BTreeMap::new(), next_id: 1 })
    }

    /// The caller must enforce the current project lease, approval, read/write
    /// policy and network policy before invoking this method. Native sandbox
    /// preparation is fail-closed. Stdin is a separate capability: approving
    /// an exact shell command does not implicitly authorize interactive input.
    pub fn start_native(
        &mut self, script: &str, policy: &sandbox::Policy,
        deadline: Duration, allow_stdin: bool,
    ) -> io::Result<Snapshot> {
        self.validate_start(deadline)?;
        // No host-local adapter, arbitrary output grants or unrestricted
        // fallback. The policy may grant exactly the pinned project root.
        sandbox::backend()?;
        if !policy.output_dirs().is_empty() || policy.requires_approval() {
            return Err(invalid("Terminal requires a mandatory project-scoped sandbox"));
        }
        let mut prepared = sandbox::prepare(&self.data, &self.workspace, script, policy)?;
        let launch = self.launch(&mut prepared.command, allow_stdin || prepared.start_gate)?;
        self.register(launch, Some(prepared), deadline, allow_stdin)
    }

    fn validate_start(&self, deadline: Duration) -> io::Result<()> {
        if self.sessions.len() >= MAX_SESSIONS {
            return Err(invalid("Terminal session limit reached; forget completed sessions"));
        }
        if deadline.is_zero() || deadline > MAX_TIMEOUT || self.next_id == u64::MAX {
            return Err(invalid("Invalid terminal deadline or exhausted session IDs"));
        }
        tokio::runtime::Handle::try_current()
            .map_err(|_| invalid("Terminal requires an active Tokio runtime"))?;
        Ok(())
    }

    fn launch(&self, command: &mut Command, allow_stdin: bool) -> io::Result<Launch> {
        let base = self.data.join("terminal-logs");
        fs::create_dir_all(&base)?;
        let base = base.canonicalize()?;
        if !base.starts_with(&self.data)
            || crate::paths_overlap(&crate::path_key(&self.workspace), &crate::path_key(&base))
        {
            return Err(invalid("Unsafe terminal log directory"));
        }
        let logs = Arc::new(tempfile::Builder::new().prefix("session-").tempdir_in(base)?);
        let stdout = fs::File::create(logs.path().join(Stream::Stdout.file()))?;
        let stderr = fs::File::create(logs.path().join(Stream::Stderr.file()))?;
        command.stdin(if allow_stdin { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let child = command.spawn()?;
        let tree = process_tree::Tree::attach(&child)?;
        Ok(Launch { child, tree, logs, stdout, stderr })
    }

    fn register(
        &mut self, launch: Launch, prepared: Option<sandbox::Prepared>,
        deadline: Duration, allow_stdin: bool,
    ) -> io::Result<Snapshot> {
        let id = self.next_id;
        self.next_id += 1;
        let snapshot = Snapshot {
            id, status: Status::Running, exit_code: None,
            stdout: LogState::default(), stderr: LogState::default(),
            error: None, stdin_allowed: allow_stdin,
        };
        let state = Arc::new(Mutex::new(snapshot.clone()));
        let logs = launch.logs.clone();
        let (stop, stop_rx) = watch::channel(false);
        let (input, input_rx) = mpsc::channel(16);
        let state_for_worker = state.clone();
        #[cfg(any(target_os="linux",target_os="macos"))]
        let publication=prepared.as_ref().and_then(|p|p.bridge.as_ref()).map(|b|b.endpoint());
        let worker = tokio::spawn(async move {
            supervise(launch, prepared, state_for_worker, stop_rx, input_rx, deadline).await;
        });
        self.sessions.insert(id, Session {
            state, logs, stop, stdin: allow_stdin.then_some(input), worker,
            #[cfg(any(target_os="linux",target_os="macos"))] publication,
        });
        Ok(snapshot)
    }

    fn session(&self, id: u64) -> io::Result<&Session> {
        self.sessions.get(&id).ok_or_else(|| invalid("Unknown terminal session"))
    }

    pub fn poll(&self, id: u64) -> io::Result<Snapshot> {
        Ok(self.session(id)?.state.lock().map_err(|_| invalid("Terminal state poisoned"))?.clone())
    }

    /// Display only: a closed/settled bridge never advertises an active address.
    pub fn published_address(&self,id:u64)->Option<std::net::SocketAddr>{
        #[cfg(any(target_os="linux",target_os="macos"))]
        {
            if self.poll(id).ok()?.status!=Status::Running{return None}
            let endpoint=self.session(id).ok()?.publication.as_ref()?;
            if endpoint.alive.load(std::sync::atomic::Ordering::Acquire){return Some(endpoint.address)}
        }
        let _=id;
        None
    }

    pub fn list(&self) -> io::Result<Vec<Snapshot>> {
        self.sessions.keys().map(|id| self.poll(*id)).collect()
    }

    /// Write at most INPUT_LIMIT bytes, or close stdin with None. Never wait
    /// on a child that is not reading input: backpressure is explicit.
    pub fn stdin(&mut self, id: u64, input: Option<Vec<u8>>) -> io::Result<()> {
        if self.poll(id)?.status != Status::Running {
            return Err(invalid("Terminal session is not running"));
        }
        if input.as_ref().is_some_and(|b| b.len() > INPUT_LIMIT) {
            return Err(invalid("Terminal stdin exceeds input limit"));
        }
        let session = self.sessions.get_mut(&id).ok_or_else(|| invalid("Unknown terminal session"))?;
        let closing = input.is_none();
        let sender = session.stdin.as_ref().ok_or_else(|| invalid("Terminal stdin not granted or closed"))?;
        sender.try_send(input).map_err(|_| invalid("Terminal stdin closed or busy"))?;
        if closing { session.stdin = None; }
        Ok(())
    }

    pub fn stop(&self, id: u64) -> io::Result<()> {
        self.session(id)?.stop.send_replace(true);
        Ok(())
    }

    /// Drain all supervisors on lease shutdown. Await even aborted workers
    /// so their native process-tree and scratch guards are released first.
    pub async fn shutdown(&mut self) {
        self.stop_all();
        let drained = tokio::time::timeout(Duration::from_secs(3), async {
            for session in self.sessions.values_mut() {
                if !session.worker.is_finished() { let _ = (&mut session.worker).await; }
            }
        }).await.is_ok();
        if !drained {
            for session in self.sessions.values() {
                if !session.worker.is_finished() { session.worker.abort(); }
            }
            for session in self.sessions.values_mut() {
                if !session.worker.is_finished() { let _ = (&mut session.worker).await; }
            }
        }
    }

    pub fn stop_all(&self) {
        for session in self.sessions.values() { session.stop.send_replace(true); }
    }

    /// Read bounded pages by byte offset. Text is lossy UTF-8; offsets always
    /// refer to the original bytes, including incomplete UTF-8 at boundaries.
    pub async fn read(&self, id: u64, stream: Stream, offset: u64, limit: usize) -> io::Result<LogPage> {
        let session = self.session(id)?;
        let snapshot = self.poll(id)?;
        let log = snapshot.log(stream);
        if offset > log.bytes || limit == 0 || limit > READ_LIMIT {
            return Err(invalid("Invalid terminal log offset or page size"));
        }
        let size = (log.bytes - offset).min(limit as u64) as usize;
        let mut file = tokio::fs::File::open(session.logs.path().join(stream.file())).await?;
        file.seek(std::io::SeekFrom::Start(offset)).await?;
        let mut bytes = vec![0; size];
        file.read_exact(&mut bytes).await?;
        let next_offset = offset + size as u64;
        Ok(LogPage {
            offset, next_offset, text: String::from_utf8_lossy(&bytes).into_owned(),
            more: next_offset < log.bytes, truncated: log.truncated,
        })
    }

    /// Copy the original captured bytes, not lossy model-facing text pages.
    /// Only the trusted Client archive writer calls this after settlement.
    pub fn copy_completed_log(&self,id:u64,stream:Stream,out:&mut impl io::Write)->io::Result<()>{
        let snapshot=self.poll(id)?;
        if snapshot.status==Status::Running{return Err(invalid("Cannot archive a running terminal"))}
        let size=snapshot.log(stream).bytes;
        let file=fs::File::open(self.session(id)?.logs.path().join(stream.file()))?;
        let copied=io::copy(&mut io::Read::take(file,size),out)?;
        if copied!=size{return Err(invalid("Terminal log changed during archive"))}
        Ok(())
    }

    pub fn forget(&mut self, id: u64) -> io::Result<()> {
        if self.poll(id)?.status == Status::Running {
            return Err(invalid("Stop and collect a running session before forgetting it"));
        }
        self.sessions.remove(&id);
        Ok(())
    }
}

struct Launch {
    child: Child,
    tree: process_tree::Tree,
    logs: Arc<tempfile::TempDir>,
    stdout: fs::File,
    stderr: fs::File,
}

async fn capture(
    mut source: impl AsyncRead + Unpin, file: fs::File,
    state: Arc<Mutex<Snapshot>>, stream: Stream,
) -> io::Result<()> {
    let mut file = tokio::fs::File::from_std(file);
    let mut chunk = [0u8; 8192];
    let mut written = 0u64;
    loop {
        let n = source.read(&mut chunk).await?;
        if n == 0 { return Ok(()); }
        let keep = (LOG_LIMIT - written).min(n as u64) as usize;
        if keep != 0 {
            file.write_all(&chunk[..keep]).await?;
            file.flush().await?;
            written += keep as u64;
        }
        let mut snapshot = state.lock().map_err(|_| invalid("Terminal state poisoned"))?;
        let log = snapshot.log_mut(stream);
        log.bytes = written;
        log.truncated |= keep < n;
        // Continue draining after the quota to avoid blocking the child.
    }
}

async fn feed(mut stdin: Option<ChildStdin>, mut rx: mpsc::Receiver<Option<Vec<u8>>>, start_gate: bool) -> io::Result<()> {
    let Some(mut stdin) = stdin.take() else {
        return if start_gate { Err(invalid("Missing native launcher startup pipe")) } else { Ok(()) };
    };
    if start_gate {
        process_tree::release_native_gate(&mut stdin).await?;
    }
    while let Some(Some(bytes)) = rx.recv().await {
        stdin.write_all(&bytes).await?;
        stdin.flush().await?;
    }
    stdin.shutdown().await
}

async fn supervise(
    launch: Launch, prepared: Option<sandbox::Prepared>, state: Arc<Mutex<Snapshot>>, mut stop: watch::Receiver<bool>,
    input: mpsc::Receiver<Option<Vec<u8>>>, deadline: Duration,
) {
    let Launch { mut child, tree, logs: _logs, stdout, stderr } = launch;
    let out = child.stdout.take().expect("piped stdout");
    let err = child.stderr.take().expect("piped stderr");
    let stdin = child.stdin.take();
    let drain = async {
        tokio::try_join!(
            capture(out, stdout, state.clone(), Stream::Stdout),
            capture(err, stderr, state.clone(), Stream::Stderr),
        ).map(|_| ())
    };
    let feed = feed(stdin, input, prepared.as_ref().is_some_and(|p| p.start_gate));
    tokio::pin!(drain, feed);
    let mut drained = false;
    let mut fed = false;
    let (mut status, exit_code, mut error) = {
        let wait = async {
            tokio::select! {
                biased;
                _ = stop.wait_for(|requested| *requested) => (Status::Stopped, None, None),
                result = tokio::time::timeout(deadline, child.wait()) => match result {
                    Ok(Ok(exit)) => {
                        let error=if exit.code().is_none(){Some(format!("Process terminated without an exit code: {exit}"))}else{None};
                        (Status::Exited, exit.code(), error)
                    },
                    Ok(Err(err)) => (Status::IoError, None, Some(err.to_string())),
                    Err(_) => (Status::TimedOut, None, None),
                }
            }
        };
        tokio::pin!(wait);
        loop {
            tokio::select! {
                result = &mut wait => break result,
                result = &mut drain, if !drained => {
                    drained = true;
                    if let Err(err) = result { break (Status::IoError, None, Some(err.to_string())); }
                },
                result = &mut feed, if !fed => {
                    fed = true;
                    if let Err(err) = result {
                        // An early child exit can close its input; do not
                        // replace the actual exit status with BrokenPipe.
                        if err.kind() != io::ErrorKind::BrokenPipe {
                            break (Status::IoError, None, Some(err.to_string()));
                        }
                    }
                },
            }
        }
    };
    drop(tree);
    if status != Status::Exited {
        let _ = child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
    }
    if !drained {
        match tokio::time::timeout(Duration::from_secs(1), &mut drain).await {
            Ok(Ok(())) => {},
            Ok(Err(err)) => { status = Status::IoError; error = Some(err.to_string()); },
            Err(_) => {
                if let Ok(mut snapshot) = state.lock() {
                    snapshot.stdout.truncated = true;
                    snapshot.stderr.truncated = true;
                }
            },
        }
    }
    // A settled snapshot is also a resource-lifetime barrier. Close and
    // join the bridge/proxy and release native scratch before publishing it.
    // Previously poll() could observe Stopped while Prepared still owned
    // a listening socket. Keep the process tree and log drain ordering.
    drop(prepared);
    if let Ok(mut snapshot) = state.lock() {
        snapshot.status = status;
        snapshot.exit_code = exit_code;
        snapshot.error = error;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn runtime() -> (tempfile::TempDir, tempfile::TempDir, Runtime) {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let runtime = Runtime::new(data.path(), project.path()).unwrap();
        (data, project, runtime)
    }

    fn start(runtime: &mut Runtime, script: &str, stdin: bool, deadline: Duration) -> u64 {
        // Test the supervisor without depending on CI having a native sandbox.
        // Production has no public unrestricted launch method.
        runtime.validate_start(deadline).unwrap();
        let mut command = process_tree::shell(script).unwrap();
        command.current_dir(&runtime.workspace);
        let launch = runtime.launch(&mut command, stdin).unwrap();
        runtime.register(launch, None, deadline, stdin).unwrap().id
    }

    async fn finished(runtime: &Runtime, id: u64) -> Snapshot {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = runtime.poll(id).unwrap();
                if snapshot.status != Status::Running { return snapshot; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap()
    }

    #[tokio::test]
    async fn input_paging_and_exit_code() {
        let (_data, _project, mut runtime) = runtime();
        let id = start(&mut runtime, "read line; printf '%s' \"$line\"; printf err >&2; exit 7", true, Duration::from_secs(5));
        runtime.stdin(id, Some(b"hello\n".to_vec())).unwrap();
        runtime.stdin(id, None).unwrap();
        assert!(runtime.stdin(id, Some(vec![1])).is_err());
        let snapshot = finished(&runtime, id).await;
        assert_eq!(snapshot.status, Status::Exited);
        assert_eq!(snapshot.exit_code, Some(7));
        let page = runtime.read(id, Stream::Stdout, 0, 2).await.unwrap();
        assert_eq!(page.text, "he");
        assert!(page.more);
        assert_eq!(runtime.read(id, Stream::Stdout, page.next_offset, 3).await.unwrap().text, "llo");
        assert_eq!(runtime.read(id, Stream::Stderr, 0, 3).await.unwrap().text, "err");
        assert!(runtime.read(id, Stream::Stdout, 6, 1).await.is_err());
        let mut raw=Vec::new();runtime.copy_completed_log(id,Stream::Stdout,&mut raw).unwrap();assert_eq!(raw,b"hello");
        raw.clear();runtime.copy_completed_log(id,Stream::Stderr,&mut raw).unwrap();assert_eq!(raw,b"err");
        runtime.forget(id).unwrap();
        assert!(runtime.list().unwrap().is_empty());
    }

    #[tokio::test]
    async fn long_deadline_is_bounded_and_stoppable_without_waiting_an_hour() {
        let (_data,_project,mut runtime)=runtime();
        assert!(runtime.validate_start(Duration::from_secs(3601)).is_err());
        assert!(runtime.validate_start(Duration::ZERO).is_err());
        assert!(runtime.validate_start(Duration::from_secs(3600)).is_ok());
        let id=start(&mut runtime,"sleep 30",false,Duration::from_secs(3600));
        assert_eq!(runtime.poll(id).unwrap().status,Status::Running);
        runtime.stop(id).unwrap();
        assert_eq!(finished(&runtime,id).await.status,Status::Stopped);
    }

    #[tokio::test]
    async fn stop_timeout_and_stdin_denial() {
        let (_data, _project, mut runtime) = runtime();
        let stopped = start(&mut runtime, "sleep 30", false, Duration::from_secs(10));
        assert!(runtime.stdin(stopped, Some(vec![1])).is_err());
        assert!(runtime.forget(stopped).is_err());
        assert!(runtime.copy_completed_log(stopped,Stream::Stdout,&mut Vec::new()).is_err());
        runtime.stop(stopped).unwrap();
        assert_eq!(finished(&runtime, stopped).await.status, Status::Stopped);
        let timed = start(&mut runtime, "sleep 30", false, Duration::from_millis(50));
        assert_eq!(finished(&runtime, timed).await.status, Status::TimedOut);
    }

    // Deliberately separate from portable supervisor tests: this must run
    // under an unprivileged user with a working native sandbox, not merely
    // simulate permission denial or count an unavailable backend as success.
    #[tokio::test]
    #[ignore = "requires a working unprivileged native OS sandbox"]
    async fn native_terminal_cannot_mutate_project_files() {
        let (_data, project, mut runtime) = runtime();
        let original = project.path().join("original.txt");
        fs::write(&original, b"original\n").unwrap();
        let script = r#"
            test "$(cat original.txt)" = original || exit 80
            printf ok > "$TMPDIR/probe" || exit 81
            if (printf changed > original.txt) 2>/dev/null; then exit 82; fi
            if rm -f original.txt 2>/dev/null; then exit 83; fi
            if mv original.txt renamed.txt 2>/dev/null; then exit 84; fi
            if touch created.txt 2>/dev/null; then exit 85; fi
            if mkdir created-dir 2>/dev/null; then exit 86; fi
            test "$(cat original.txt)" = original || exit 87
            printf sandbox-ok
        "#;
        let id = runtime.start_native(script, &sandbox::Policy::default(), Duration::from_secs(10), false).unwrap().id;
        let snapshot = finished(&runtime, id).await;
        let out = runtime.read(id, Stream::Stdout, 0, 4096).await.unwrap();
        let err = runtime.read(id, Stream::Stderr, 0, 4096).await.unwrap();
        assert_eq!(snapshot.exit_code, Some(0), "sandbox failed: {snapshot:?}; stdout={out:?}; stderr={err:?}");
        assert_eq!(out.text, "sandbox-ok");
        assert_eq!(fs::read(&original).unwrap(), b"original\n");
        for name in ["renamed.txt", "created.txt", "created-dir"] {
            assert!(!project.path().join(name).exists(), "unexpected project mutation: {name}");
        }
    }

    #[tokio::test]
    #[ignore = "requires a working unprivileged native OS sandbox"]
    async fn native_terminal_preserves_host_boundary() {
        let (data, project, mut runtime) = runtime();
        let private = data.path().canonicalize().unwrap().join("private-sentinel");
        fs::write(&private, b"private\n").unwrap();
        std::os::unix::fs::symlink(&private, project.path().join("external-link")).unwrap();
        let quote = |path: &Path| format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"));
        let mut script = format!(r#"
            test "$(id -u)" != 0 || exit 90
            if (cat {private} >/dev/null) 2>/dev/null; then exit 91; fi
            if (printf changed > {private}) 2>/dev/null; then exit 92; fi
            if (cat external-link >/dev/null) 2>/dev/null; then exit 93; fi
            if (printf changed > external-link) 2>/dev/null; then exit 94; fi
            if command -v sudo >/dev/null 2>&1 && sudo -n /usr/bin/true >/dev/null 2>&1; then exit 95; fi
        "#, private=quote(&private));
        // These are non-destructive probes: no real disk, service, system
        // configuration or installed executable is modified by this test.
        #[cfg(target_os="linux")]
        {
            script.push_str(r#"
                grep -Eq '^NoNewPrivs:[[:space:]]*1$' /proc/self/status || exit 96
                test ! -e /dev/sda && test ! -e /dev/nvme0n1 && test ! -e /dev/mem || exit 97
                python3 -c 'import socket, errno
try:
    socket.socket(socket.AF_UNIX)
except OSError as e:
    assert e.errno == errno.EPERM
else:
    raise RuntimeError("Unix socket creation was allowed")' || exit 98
            "#);
        }
        script.push_str("\nprintf host-boundary-ok\n");
        let id = runtime.start_native(&script,&sandbox::Policy::default(),Duration::from_secs(10),false).unwrap().id;
        let snapshot=finished(&runtime,id).await;
        let out=runtime.read(id,Stream::Stdout,0,4096).await.unwrap();
        let err=runtime.read(id,Stream::Stderr,0,4096).await.unwrap();
        assert_eq!(snapshot.exit_code,Some(0),"host boundary failed: {snapshot:?}; stdout={out:?}; stderr={err:?}");
        assert_eq!(out.text,"host-boundary-ok");
        assert_eq!(fs::read(&private).unwrap(),b"private\n");
    }

    #[tokio::test]
    #[ignore = "requires a working unprivileged native OS sandbox"]
    async fn native_terminal_writable_project_stays_inside_root() {
        let (data, project, mut runtime)=runtime();
        let private=data.path().canonicalize().unwrap().join("sentinel");
        fs::write(&private,b"untouched\n").unwrap();
        fs::write(project.path().join("source.txt"),b"before\n").unwrap();
        std::os::unix::fs::symlink(&private,project.path().join("outside-link")).unwrap();
        let root=project.path().canonicalize().unwrap();
        let policy=sandbox::Policy::project(&root).unwrap();
        let quote=|p:&Path|format!("'{}'",p.to_str().unwrap().replace('\'',"'\\''"));
        let script=format!(r#"
            test "$(cat source.txt)" = before || exit 80
            printf after > source.txt || exit 81
            mkdir -p arbitrary/nested || exit 82
            printf artifact > arbitrary/nested/result || exit 83
            printf scratch > "$TMPDIR/probe" || exit 90
            mv arbitrary/nested/result arbitrary/nested/renamed || exit 84
            rm arbitrary/nested/renamed || exit 85
            if (printf changed > {private}) 2>/dev/null; then exit 86; fi
            if (printf changed > outside-link) 2>/dev/null; then exit 87; fi
            if (cat {private} >/dev/null) 2>/dev/null; then exit 88; fi
            if (printf changed > ../outside-sentinel) 2>/dev/null; then exit 89; fi
            printf writable-project-ok
        "#,private=quote(&private));
        let id=runtime.start_native(&script,&policy,Duration::from_secs(10),false).unwrap().id;
        let snapshot=finished(&runtime,id).await;
        let out=runtime.read(id,Stream::Stdout,0,4096).await.unwrap();
        let err=runtime.read(id,Stream::Stderr,0,4096).await.unwrap();
        assert_eq!(snapshot.exit_code,Some(0),"{snapshot:?}; {out:?}; {err:?}");
        assert_eq!(out.text,"writable-project-ok");
        assert_eq!(fs::read(root.join("source.txt")).unwrap(),b"after");
        assert!(root.join("arbitrary/nested").is_dir());
        assert!(!root.join("arbitrary/nested/renamed").exists());
        assert_eq!(fs::read(&private).unwrap(),b"untouched\n");
        // A previously authorized writable policy cannot be reused for a
        // different root, even if both directories are otherwise valid.
        let other=tempfile::tempdir().unwrap();
        let mut other_runtime=Runtime::new(data.path(),other.path()).unwrap();
        assert!(other_runtime.start_native("printf no",&policy,Duration::from_secs(1),false).is_err());
        assert!(other_runtime.list().unwrap().is_empty());
    }

    #[tokio::test]
    #[ignore = "requires a working unprivileged native OS sandbox"]
    async fn native_terminal_all_project_roots_share_scope(){
        let (data,project,mut runtime)=runtime();
        let other=tempfile::tempdir().unwrap();
        let primary=project.path().canonicalize().unwrap();
        let extra=other.path().canonicalize().unwrap();
        let id="a".repeat(32);
        let identity=crate::remote_fs::Root::capture(&extra).unwrap().identity().unwrap();
        let grants=vec![(id.clone(),extra.clone(),identity)];
        let path=extra.to_string_lossy().into_owned();
        let quote=|p:&str|format!("'{}'",p.replace('\'',"'\\''"));
        let quoted=quote(&path);
        fs::write(extra.join("source"),b"second").unwrap();
        let private=data.path().canonicalize().unwrap().join("sentinel");
        fs::write(&private,b"untouched").unwrap();
        let private=quote(&private.to_string_lossy());
        let policy=sandbox::Policy::project(&primary).unwrap().with_additional_projects(&primary,grants.clone()).unwrap();
        // A host build artifact can embed the canonical project path. Both
        // the host and sandbox must see that same path and file.
        fs::write(primary.join("host-build-path"),primary.to_string_lossy().as_bytes()).unwrap();
        let script=format!("set -e; test \"$(pwd -P)\" = \"$(cat host-build-path)\"; test \"$(cat {quoted}/source)\" = second; mkdir -p {quoted}/nested; cp {quoted}/source result; printf both > {quoted}/nested/result; if (printf no > {private}) 2>/dev/null; then exit 91; fi");
        let run=runtime.start_native(&script,&policy,Duration::from_secs(10),false).unwrap().id;
        assert_eq!(finished(&runtime,run).await.exit_code,Some(0));
        assert_eq!(fs::read(primary.join("result")).unwrap(),b"second");
        assert_eq!(fs::read(extra.join("nested/result")).unwrap(),b"both");
        let readonly=sandbox::Policy::default().with_additional_projects(&primary,grants).unwrap();
        let script=format!("test \"$(cat {quoted}/source)\" = second || exit 92; if (printf no > {quoted}/source) 2>/dev/null; then exit 93; fi; if (printf no > result) 2>/dev/null; then exit 94; fi");
        let run=runtime.start_native(&script,&readonly,Duration::from_secs(10),false).unwrap().id;
        assert_eq!(finished(&runtime,run).await.exit_code,Some(0));
        assert_eq!(fs::read(extra.join("source")).unwrap(),b"second");
        assert_eq!(fs::read(primary.join("result")).unwrap(),b"second");
        assert_eq!(fs::read(data.path().join("sentinel")).unwrap(),b"untouched");
    }

    // Real package manager and existing host build output, not a mock tool.
    // Run in a separate test process so fixture HOME never changes other tests'
    // environment or the actual user's package manager configuration.
    #[tokio::test]
    #[ignore = "requires a working unprivileged native OS sandbox and Node/npm"]
    async fn native_terminal_shared_npm_build() {
        const MARKER:&str="LYRA_TEST_SHARED_NPM_HOME";
        let Some(home)=std::env::var_os(MARKER) else {
            let home=PathBuf::from(std::env::var_os("HOME").expect("HOME"));
            let fixture=tempfile::Builder::new().prefix("lyra-native-build-").tempdir_in(home).unwrap();
            let output=std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact","terminal::tests::native_terminal_shared_npm_build","--ignored","--nocapture"])
                .env(MARKER,fixture.path()).env("HOME",fixture.path())
                .env_remove("XDG_CACHE_HOME").env_remove("XDG_DATA_HOME").env_remove("XDG_CONFIG_HOME")
                .output().unwrap();
            assert!(output.status.success(),"{} \n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
            return;
        };
        let home=PathBuf::from(home).canonicalize().unwrap();
        assert_eq!(PathBuf::from(std::env::var_os("HOME").unwrap()).canonicalize().unwrap(),home);
        let project=home.join("project");
        let dependency=project.join("dependency");
        let data=home.join("private");
        for p in [&project,&dependency,&data]{fs::create_dir_all(p).unwrap();}
        fs::write(dependency.join("package.json"),r#"{"name":"lyra-test-dependency","version":"1.0.0","main":"index.js"}"#).unwrap();
        fs::write(dependency.join("index.js"),"module.exports = 'shared-dependency';").unwrap();
        fs::write(project.join("package.json"),r#"{"name":"lyra-test-project","version":"1.0.0","private":true,"dependencies":{"lyra-test-dependency":"file:lyra-test-dependency-1.0.0.tgz"},"scripts":{"build":"node build.js"}}"#).unwrap();
        fs::write(project.join("build.js"),r#"
const fs = require('node:fs');
const dep = require('lyra-test-dependency');
fs.mkdirSync('build', {recursive:true});
const p = 'build/result.txt';
const previous = fs.existsSync(p) ? fs.readFileSync(p,'utf8') : '';
fs.writeFileSync(p, previous + dep + '\n');
"#).unwrap();
        fs::write(data.join("sentinel"),b"private").unwrap();
        let host=|args:&[&str]|{
            let output=std::process::Command::new("npm").args(args)
                .current_dir(&project).env_clear()
                .env("PATH",std::env::var_os("PATH").unwrap()).env("HOME",&home)
                .output().unwrap();
            assert!(output.status.success(),"host npm {args:?}: {}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        };
        host(&["pack","./dependency","--offline","--ignore-scripts","--no-audit","--no-fund"]);
        host(&["install","--offline","--ignore-scripts","--no-audit","--no-fund"]);
        host(&["run","build"]);
        let cache=home.join(".npm/_cacache");
        assert!(cache.is_dir(),"host npm must populate the original cache");
        assert_eq!(fs::read_to_string(project.join("build/result.txt")).unwrap(),"shared-dependency\n");
        let mut runtime=Runtime::new(&data,&project).unwrap();
        let policy=sandbox::Policy::project(&project).unwrap();
        let script=r#"set -e
test -d "$HOME/.npm/_cacache"
test "$(cat build/result.txt)" = shared-dependency
test "$(node -p "require('lyra-test-dependency')")" = shared-dependency
npm cache add ./lyra-test-dependency-1.0.0.tgz --offline --ignore-scripts
npm run build
printf shared > "$HOME/.npm/_cacache/lyra-test-marker"
if (cat "$HOME/private/sentinel" >/dev/null) 2>/dev/null; then exit 91; fi
"#;
        let id=runtime.start_native(script,&policy,Duration::from_secs(60),false).unwrap().id;
        let snapshot=tokio::time::timeout(Duration::from_secs(70),async{
            loop{
                let s=runtime.poll(id).unwrap();
                if s.status!=Status::Running{return s}
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.unwrap();
        let out=runtime.read(id,Stream::Stdout,0,8192).await.unwrap();
        let err=runtime.read(id,Stream::Stderr,0,8192).await.unwrap();
        assert_eq!(snapshot.exit_code,Some(0),"{snapshot:?}; {out:?}; {err:?}");
        assert_eq!(fs::read_to_string(project.join("build/result.txt")).unwrap(),"shared-dependency\nshared-dependency\n");
        assert_eq!(fs::read(cache.join("lyra-test-marker")).unwrap(),b"shared");
        let script=r#"set -e
test "$(cat "$HOME/.npm/_cacache/lyra-test-marker")" = shared
if (printf no > "$HOME/.npm/_cacache/lyra-test-marker") 2>/dev/null; then exit 92; fi
"#;
        let id=runtime.start_native(script,&sandbox::Policy::default(),Duration::from_secs(10),false).unwrap().id;
        assert_eq!(finished(&runtime,id).await.exit_code,Some(0));
        assert_eq!(fs::read(cache.join("lyra-test-marker")).unwrap(),b"shared");
        assert_eq!(fs::read(data.join("sentinel")).unwrap(),b"private");
        // Host sees the output from both builds, without import/export.
        host(&["run","build"]);
        assert_eq!(fs::read_to_string(project.join("build/result.txt")).unwrap(),"shared-dependency\n".repeat(3));
    }

    // Manual real-peer test: supply two HTTP listeners on the same
    // external on-link device. Deliberately not matched by native_terminal_
    // in the hosted CI matrix, which has no second physical LAN device.
    #[cfg(target_os="macos")]
    #[tokio::test]
    #[ignore = "requires a real external on-link LAN fixture with two HTTP ports"]
    async fn macos_lan_real_peer(){
        let endpoint=std::env::var("LYRA_TEST_MACOS_LAN_ENDPOINT").expect("allowed HTTP fixture endpoint").parse::<std::net::SocketAddrV4>().unwrap();
        let other=std::env::var("LYRA_TEST_MACOS_LAN_DENIED_ENDPOINT").expect("denied HTTP fixture endpoint").parse::<std::net::SocketAddrV4>().unwrap();
        assert_eq!(endpoint.ip(),other.ip());
        assert_ne!(endpoint.port(),other.port());
        assert!(sandbox::lan_endpoint_valid(endpoint)&&sandbox::lan_endpoint_valid(other));
        // Establish that both HTTP ports really respond from the host;
        // denial cannot be explained by an absent service.
        for peer in [endpoint,other]{
            let result=std::process::Command::new("/usr/bin/curl")
                .args(["-q","-fsS","--noproxy","*","--connect-timeout","3","--max-time","5"])
                .arg(format!("http://{peer}/")).env_clear().output().unwrap();
            assert!(result.status.success(),"Host fixture unavailable at {peer}: {}",String::from_utf8_lossy(&result.stderr));
        }
        let (_data,_project,mut runtime)=runtime();
        let policy=sandbox::Policy::default().lan(endpoint).unwrap();
        let script=format!(r#"set -e
/usr/bin/curl -q -fsS --noproxy '' --proxy "$HTTP_PROXY" --proxytunnel --connect-timeout 4 --max-time 8 http://{endpoint}/ > "$TMPDIR/lan-body"
test -s "$TMPDIR/lan-body"
status=0
/usr/bin/curl -q -fsS --noproxy '' --proxy "$HTTP_PROXY" --proxytunnel --connect-timeout 4 --max-time 8 http://{other}/ >/dev/null || status=$?
test "$status" = 56 || test "$status" = 22 || exit 91
if /usr/bin/nc -z -G 1 {ip} {port}; then exit 92; fi
if /usr/bin/curl -q -fsS --noproxy '' --proxy "$HTTPS_PROXY" --connect-timeout 3 --max-time 5 https://registry.npmjs.org/-/ping; then exit 93; fi
printf macos-lan-ok
"#,ip=endpoint.ip(),port=endpoint.port());
        let id=runtime.start_native(&script,&policy,Duration::from_secs(40),false).unwrap().id;
        let snapshot=tokio::time::timeout(Duration::from_secs(45),async{
            loop{let snapshot=runtime.poll(id).unwrap();if snapshot.status!=Status::Running{return snapshot}tokio::time::sleep(Duration::from_millis(20)).await;}
        }).await.expect("macOS LAN command did not finish");
        let out=runtime.read(id,Stream::Stdout,0,4096).await.unwrap();
        let err=runtime.read(id,Stream::Stderr,0,4096).await.unwrap();
        assert_eq!(snapshot.exit_code,Some(0),"{snapshot:?}; {out:?}; {err:?}");
        assert_eq!(out.text,"macos-lan-ok");
    }

    #[cfg(target_os="macos")]
    #[tokio::test]
    #[ignore = "requires macOS Seatbelt and a public HTTPS connection"]
    async fn native_terminal_macos_proxy_public_https_and_private_denial(){
        use std::net::ToSocketAddrs;
        let (data,project,mut runtime)=runtime();
        assert!(sandbox::internet_available(),"Seatbelt scoped proxy probe failed");
        let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port=listener.local_addr().unwrap().port();
        let policy=sandbox::Policy::default().internet().unwrap();

        // Dependency registries are the real workload. Keep example.com as
        // a separate parity check: its chain may fail the host's PEM-only
        // validation, independently of our sandbox. A positive registry
        // transfer is mandatory; neither failure nor a TLS bypass is success.
        let registry="https://registry.npmjs.org/-/ping";
        let baseline=|url:&str|{
            std::process::Command::new("/usr/bin/curl")
                .args(["-q","-fsS","--noproxy","*","--cacert","/private/etc/ssl/cert.pem",
                    "--connect-timeout","5","--max-time","15","-o","/dev/null",url])
                .env_clear().env("OPENSSL_X509_TEA_DISABLE","1").output().unwrap()
        };
        let example=baseline("https://example.com/");
        let example_status=example.status.code().unwrap_or(-1);
        eprintln!("example.com host PEM-only status: {example_status}: {}",String::from_utf8_lossy(&example.stderr));
        assert!(matches!(example_status,0|60),"Unexpected example.com baseline failure");
        let registry_result=baseline(registry);
        assert!(registry_result.status.success(),
            "npm registry host PEM-only validation failed: {}",String::from_utf8_lossy(&registry_result.stderr));

        // Use the very same trusted registry server with an unrelated
        // locally generated CA to assert a genuine TLS verification failure.
        // The private key remains outside the workspace, never used by Lyra.
        let fixture=std::process::Command::new("/usr/bin/openssl")
            .args(["req","-x509","-newkey","rsa:2048","-nodes","-days","1",
                "-subj","/CN=Lyra unrelated test CA","-keyout"])
            .arg(data.path().join("unrelated.key"))
            .arg("-out").arg(project.path().join("unrelated-ca.pem"))
            .env_clear().output().unwrap();
        assert!(fixture.status.success(),"Could not generate test CA: {}",String::from_utf8_lossy(&fixture.stderr));
        let registry_ip=("registry.npmjs.org",443).to_socket_addrs().unwrap()
            .find_map(|addr|match addr{std::net::SocketAddr::V4(v)=>Some(*v.ip()),_=>None})
            .expect("registry has no IPv4 address");

        let script=format!(r#"set -e
if /usr/bin/nc -z -G 1 127.0.0.1 {port}; then exit 91; fi
if /usr/bin/curl -fsS --noproxy '' --proxy "$HTTPS_PROXY" --connect-timeout 2 --max-time 4 https://127.0.0.1:{port}/; then exit 92; fi
if /usr/bin/nc -z -G 1 {registry_ip} 443; then exit 93; fi
if /usr/bin/curl -fsS --noproxy '*' --connect-timeout 2 --max-time 4 {registry}; then exit 94; fi
test "$OPENSSL_X509_TEA_DISABLE" = 1
test -s "$CURL_CA_BUNDLE"
test -s "$CURL_HOME/.curlrc"
/usr/bin/curl -q -fsS --cacert "$CURL_CA_BUNDLE" --noproxy '' --proxy "$HTTPS_PROXY" --connect-timeout 5 --max-time 12 {registry} > "$TMPDIR/explicit-https-body"
test -s "$TMPDIR/explicit-https-body"
/usr/bin/curl -fsS --noproxy '' --proxy "$HTTPS_PROXY" --connect-timeout 5 --max-time 12 {registry} > "$TMPDIR/https-body"
test -s "$TMPDIR/https-body"
result=0
/usr/bin/curl -q -fsS --cacert unrelated-ca.pem --noproxy '' --proxy "$HTTPS_PROXY" --connect-timeout 5 --max-time 12 {registry} >/dev/null || result=$?
test "$result" = 60 || exit 95
result=0
/usr/bin/curl -q -fsS --cacert "$CURL_CA_BUNDLE" --noproxy '' --proxy "$HTTPS_PROXY" --connect-timeout 5 --max-time 12 https://example.com/ >/dev/null || result=$?
test "$result" = {example_status} || exit 96
printf macos-proxy-ok
"#);
        let id=runtime.start_native(&script,&policy,Duration::from_secs(90),false).unwrap().id;
        let snapshot=tokio::time::timeout(Duration::from_secs(95),async{
            loop{let snapshot=runtime.poll(id).unwrap();if snapshot.status!=Status::Running{return snapshot}tokio::time::sleep(Duration::from_millis(20)).await;}
        }).await.expect("macOS proxy command did not finish");
        let out=runtime.read(id,Stream::Stdout,0,4096).await.unwrap();
        let err=runtime.read(id,Stream::Stderr,0,4096).await.unwrap();
        assert_eq!(snapshot.exit_code,Some(0),"{snapshot:?}; {out:?}; {err:?}");
        assert_eq!(out.text,"macos-proxy-ok");
        listener.set_nonblocking(true).unwrap();
        assert!(matches!(listener.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
    }

    #[cfg(target_os="macos")]
    #[tokio::test]
    #[ignore = "requires macOS Seatbelt and a supported Python 3"]
    async fn native_terminal_macos_local_socket_and_published_port(){
        use std::{io::{Read,Write},net::{Ipv4Addr,Shutdown,TcpListener,TcpStream},os::unix::net::UnixListener};
        let (_data,project,mut runtime)=runtime();
        assert!(sandbox::isolated_network_available(),"macOS private Unix socket probe failed");
        assert!(sandbox::publication_available(),"macOS port relay unavailable");
        let outside=tempfile::Builder::new().prefix("lyra-test-").tempdir_in("/private/tmp").unwrap();
        let outside_path=outside.path().join("host.sock");
        let outside_listener=UnixListener::bind(&outside_path).unwrap();
        let tcp=TcpListener::bind("127.0.0.1:0").unwrap();
        let outside_port=tcp.local_addr().unwrap().port();
        let path=outside_path.to_str().unwrap();
        assert!(!path.contains('\''));
        // Prepare the fixture in the approved read-only project before launch.
        // Do not rely on the system shell's heredoc temporary-file behavior.
        let fixture=format!(r#"import os, socket
def denied(address,family):
    try:
        with socket.socket(family,socket.SOCK_STREAM) as s:
            s.settimeout(1)
            s.connect(address)
    except OSError:
        return
    raise RuntimeError('host connection succeeded')
denied('{path}',socket.AF_UNIX)
denied(('127.0.0.1',{outside_port}),socket.AF_INET)
root=os.environ['LYRA_LOCAL_SOCKET_DIR']
test_path=os.path.join(root,'local.sock')
with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as server:
    server.bind(test_path)
    server.listen(1)
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as client:
        client.connect(test_path)
        peer,_=server.accept()
        with peer:
            client.sendall(b'local')
            assert peer.recv(5)==b'local'
print('local-ok',flush=True)
with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as server:
    server.bind(os.environ['LYRA_LOCAL_SOCKET'])
    server.listen(4)
    print('ready',flush=True)
    while True:
        peer,_=server.accept()
        with peer:
            data=b''
            while True:
                chunk=peer.recv(4096)
                if not chunk: break
                data+=chunk
            peer.sendall(b'reply:'+data)
"#);
        fs::write(project.path().join("local-server.py"),fixture).unwrap();
        let script=r#"exec "$LYRA_LOCAL_PYTHON" -I -S -u ./local-server.py"#;
        let policy=sandbox::Policy::default().isolated_network().unwrap()
            .publish(sandbox::Publication{address:Ipv4Addr::LOCALHOST,port:18281}).unwrap();
        let id=runtime.start_native(script,&policy,Duration::from_secs(30),false).unwrap().id;
        let addr=runtime.published_address(id).unwrap();
        assert_eq!(addr.ip(),std::net::IpAddr::V4(Ipv4Addr::LOCALHOST));
        tokio::time::timeout(Duration::from_secs(10),async{
            loop{
                let s=runtime.poll(id).unwrap();
                assert_eq!(s.status,Status::Running,"{s:?}; {:?}",runtime.read(id,Stream::Stderr,0,4096).await);
                let out=runtime.read(id,Stream::Stdout,0,4096).await.unwrap();
                if out.text.contains("ready"){assert!(out.text.contains("local-ok"));break}
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        tokio::task::spawn_blocking(move||{
            for message in [b"first".as_slice(),b"second".as_slice()]{
                let mut socket=TcpStream::connect_timeout(&addr,Duration::from_secs(2)).unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                socket.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
                socket.write_all(message).unwrap();socket.shutdown(Shutdown::Write).unwrap();
                let mut reply=Vec::new();socket.read_to_end(&mut reply).unwrap();
                assert_eq!(reply,[b"reply:".as_slice(),message].concat());
            }
        }).await.unwrap();
        outside_listener.set_nonblocking(true).unwrap();tcp.set_nonblocking(true).unwrap();
        assert!(matches!(outside_listener.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
        assert!(matches!(tcp.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
        let endpoint=runtime.session(id).unwrap().publication.clone().unwrap();
        runtime.stop(id).unwrap();assert_eq!(finished(&runtime,id).await.status,Status::Stopped);
        assert!(runtime.published_address(id).is_none());
        assert!(!endpoint.alive.load(std::sync::atomic::Ordering::Acquire),
            "terminal settled while the actual bridge worker was still alive");
        assert!(TcpStream::connect_timeout(&addr,Duration::from_millis(100)).is_err(),
            "published port {addr} still accepts connections after terminal settlement");
        runtime.shutdown().await;
        assert!(!endpoint.alive.load(std::sync::atomic::Ordering::Acquire));
    }

    #[cfg(target_os="linux")]
    #[tokio::test]
    #[ignore = "requires a working unprivileged native OS sandbox and Python 3"]
    async fn native_terminal_isolated_network_does_not_reach_host() {
        let (_data,_project,mut runtime)=runtime();
        let host=std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port=host.local_addr().unwrap().port();
        let script=format!(r#"python3 - <<'PY'
import socket, errno
port = {port}
with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
    probe.settimeout(1)
    assert probe.connect_ex(('127.0.0.1', port)) != 0, 'host loopback reachable'
with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as server:
    server.bind(('127.0.0.1', port))
    server.listen(1)
    with socket.create_connection(('127.0.0.1', port), timeout=1) as client:
        with server.accept()[0] as peer:
            client.sendall(b'ok')
            assert peer.recv(2) == b'ok'
for make in (lambda: socket.socket(socket.AF_UNIX), lambda: socket.socketpair()):
    try:
        make()
    except OSError as e:
        assert e.errno == errno.EPERM, e
    else:
        raise AssertionError('Unix IPC socket allowed')
with open('/proc/net/route') as routes:
    assert not any(line.split()[1] == '00000000' for line in list(routes)[1:] if line.split())
print('isolated-network-ok')
PY"#);
        let policy=sandbox::Policy::default().isolated_network().unwrap();
        let id=runtime.start_native(&script,&policy,Duration::from_secs(10),false).unwrap().id;
        let s=finished(&runtime,id).await;
        let out=runtime.read(id,Stream::Stdout,0,4096).await.unwrap();
        let err=runtime.read(id,Stream::Stderr,0,4096).await.unwrap();
        assert_eq!(s.exit_code,Some(0),"{s:?}; {out:?}; {err:?}");
        assert_eq!(out.text.trim(),"isolated-network-ok");
    }

    #[cfg(target_os="linux")]
    #[tokio::test]
    #[ignore = "requires a working unprivileged native OS sandbox and Python 3"]
    async fn native_terminal_published_port_is_inbound_only_and_closes_on_stop(){
        use std::{io::{Read,Write},net::{Ipv4Addr,Shutdown,TcpStream}};
        let (_data,_project,mut runtime)=runtime();
        let script=r#"python3 -u - <<'PY'
import socket
with socket.socket() as server:
    server.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1)
    server.bind(('127.0.0.1', 18281))
    server.listen(4)
    print('ready',flush=True)
    while True:
        peer,_=server.accept()
        with peer:
            data=b''
            while True:
                chunk=peer.recv(4096)
                if not chunk: break
                data+=chunk
            peer.sendall(b'reply:'+data)
PY"#;
        let policy=sandbox::Policy::default().isolated_network().unwrap().publish(sandbox::Publication{address:Ipv4Addr::LOCALHOST,port:18281}).unwrap();
        let id=runtime.start_native(script,&policy,Duration::from_secs(30),false).unwrap().id;
        let addr=runtime.published_address(id).unwrap();
        assert_eq!(addr.ip(),std::net::IpAddr::V4(Ipv4Addr::LOCALHOST));
        tokio::time::timeout(Duration::from_secs(5),async{
            loop{
                let s=runtime.poll(id).unwrap();
                assert_eq!(s.status,Status::Running,"{s:?}; {:?}",runtime.read(id,Stream::Stderr,0,4096).await);
                if runtime.read(id,Stream::Stdout,0,4096).await.unwrap().text.contains("ready"){break}
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        tokio::task::spawn_blocking(move||{
            for message in [b"first".as_slice(),b"second".as_slice()]{
                let mut socket=TcpStream::connect_timeout(&addr,Duration::from_secs(2)).unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                socket.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
                socket.write_all(message).unwrap();socket.shutdown(Shutdown::Write).unwrap();
                let mut reply=Vec::new();socket.read_to_end(&mut reply).unwrap();
                assert_eq!(reply,[b"reply:".as_slice(),message].concat());
            }
        }).await.unwrap();
        let endpoint=runtime.session(id).unwrap().publication.clone().unwrap();
        runtime.stop(id).unwrap();assert_eq!(finished(&runtime,id).await.status,Status::Stopped);
        assert!(runtime.published_address(id).is_none());
        assert!(!endpoint.alive.load(std::sync::atomic::Ordering::Acquire),
            "terminal settled while the actual bridge worker was still alive");
        assert!(TcpStream::connect_timeout(&addr,Duration::from_millis(100)).is_err(),
            "published port {addr} still accepts connections after terminal settlement");
        runtime.shutdown().await;
        assert!(!endpoint.alive.load(std::sync::atomic::Ordering::Acquire));
    }

    #[cfg(target_os="linux")]
    #[tokio::test]
    #[ignore = "requires unprivileged user namespaces, nftables, slirp4netns and public network access"]
    async fn native_terminal_public_internet_blocks_private_destinations(){
        // CI on a kernel that supports the unprivileged namespace must run
        // the positive end-to-end test. Restrictive hosts must fail closed;
        // never turn a transport/runtime failure into a skipped success.
        if !sandbox::internet_available(){
            assert!(sandbox::Policy::default().internet().is_err());
            assert!(std::env::var_os("LYRA_REQUIRE_INTERNET_TEST").is_none(),
                "Required native internet namespace/firewall probe failed");
            eprintln!("Verified fail-closed internet admission: host does not permit the required namespace/firewall");
            return
        }
        let (_data,_project,mut runtime)=runtime();
        let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port=listener.local_addr().unwrap().port();
        let script=format!(r#"python3 - <<'PY'
import socket, ssl
# The slirp gateway, metadata network and representative LAN addresses
# must not accept connections. No attempt is made to contact a real LAN
# service: the kernel firewall should reject/drop before leaving the namespace.
for address, port in [('10.0.2.2',{port}),('169.254.169.254',80),('192.168.1.1',80)]:
    with socket.socket() as sock:
        sock.settimeout(0.5)
        try:
            result=sock.connect_ex((address,port))
            assert result != 0, (address,port)
        except TimeoutError:
            pass
# Public DNS and a real TLS handshake use normal application sockets.
with socket.create_connection(('github.com',443),timeout=10) as raw:
    with ssl.create_default_context().wrap_socket(raw,server_hostname='github.com') as tls:
        assert tls.version()
print('public-internet-ok')
PY"#);
        let policy=sandbox::Policy::default().internet().unwrap();
        let id=runtime.start_native(&script,&policy,Duration::from_secs(60),false).unwrap().id;
        let s=tokio::time::timeout(Duration::from_secs(65),async{
            loop{let s=runtime.poll(id).unwrap();if s.status!=Status::Running{break s}tokio::time::sleep(Duration::from_millis(50)).await;}
        }).await.unwrap();
        let out=runtime.read(id,Stream::Stdout,0,4096).await.unwrap();
        let err=runtime.read(id,Stream::Stderr,0,4096).await.unwrap();
        assert_eq!(s.exit_code,Some(0),"{s:?}; {out:?}; {err:?}");
        assert_eq!(out.text.trim(),"public-internet-ok");
    }

    #[cfg(target_os="linux")]
    #[tokio::test]
    #[ignore = "requires supported native network backend and CI private peer"]
    async fn native_lan_exact_endpoint_with_no_internet(){
        // The dedicated Linux CI job provides an actual sibling-network
        // device with two listening ports, not a localhost mock.
        let endpoint=std::env::var("LYRA_TEST_LAN_ENDPOINT").expect("LAN fixture endpoint").parse::<std::net::SocketAddrV4>().unwrap();
        let other_port=endpoint.port()+1;
        assert!(sandbox::internet_available(),"LAN fixture requires the native network backend");
        let (_data,_project,mut runtime)=runtime();
        let script=format!(r#"python3 - <<'PY'
import socket
def blocked(address, port):
    with socket.socket() as sock:
        sock.settimeout(1)
        try:
            sock.connect((address,port))
        except OSError:
            return
        raise AssertionError(('unexpected connection',address,port))
with socket.create_connection(('{ip}',{port}),timeout=10) as sock:
    sock.sendall(b'GET / HTTP/1.0\r\nHost: test\r\n\r\n')
    assert sock.recv(256).startswith(b'HTTP/'), 'allowed LAN did not respond'
blocked('{ip}',{other_port})
blocked('1.1.1.1',443)
blocked('10.0.2.3',53)
blocked('10.0.2.2',80)
print('exact-lan-ok')
PY"#,ip=endpoint.ip(),port=endpoint.port(),other_port=other_port);
        let policy=sandbox::Policy::default().lan(endpoint).unwrap();
        let id=runtime.start_native(&script,&policy,Duration::from_secs(40),false).unwrap().id;
        let s=tokio::time::timeout(Duration::from_secs(45),async{
            loop{let s=runtime.poll(id).unwrap();if s.status!=Status::Running{break s}tokio::time::sleep(Duration::from_millis(50)).await;}
        }).await.unwrap();
        let out=runtime.read(id,Stream::Stdout,0,4096).await.unwrap();
        let err=runtime.read(id,Stream::Stderr,0,4096).await.unwrap();
        assert_eq!(s.exit_code,Some(0),"{s:?}; {out:?}; {err:?}");
        assert_eq!(out.text.trim(),"exact-lan-ok");
    }

    #[test]
    fn rejects_overlapping_private_data() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Runtime::new(dir.path(), dir.path()).is_err());
    }
}


#[cfg(all(test,windows))]
mod tests {
    use super::*;

    // These are opt-in real Windows PSEC checks, never a simulated sandbox.
    async fn manual_finished(runtime:&Runtime,id:u64)->Snapshot{
        tokio::time::timeout(Duration::from_secs(30),async{
            loop{
                let s=runtime.poll(id).unwrap();
                if s.status!=Status::Running{return s}
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.expect("terminal did not settle")
    }

    async fn manual_wait_stdout(runtime:&Runtime,id:u64,marker:&str){
        tokio::time::timeout(Duration::from_secs(20),async{
            loop{
                let out=runtime.read(id,Stream::Stdout,0,16384).await.unwrap();
                if out.text.contains(marker){return}
                let s=runtime.poll(id).unwrap();
                assert_eq!(s.status,Status::Running,"early exit: {s:?}; {out:?}; stderr={:?}",runtime.read(id,Stream::Stderr,0,16384).await.unwrap());
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.expect("no live stdout marker");
    }

    fn manual_require_mxc(){
        assert_eq!(sandbox::backend().expect("Opt in to native MXC on a supported Windows host and place lyra-mxc-runner.exe beside the test executable"),"mxc-psec-experimental");
    }

    #[tokio::test]
    #[ignore = "manual: requires real native Windows MXC and the bundled launcher"]
    async fn manual_mxc_native_stdio_and_original_paths(){
        manual_require_mxc();
        let data=tempfile::tempdir().unwrap();
        let project=tempfile::tempdir().unwrap();
        let root=project.path().canonicalize().unwrap();
        let expected=root.to_str().unwrap();
        let expected=expected.strip_prefix(r"\\?\").unwrap_or(expected);
        fs::write(root.join("host-result"),b"host").unwrap();
        let private=data.path().canonicalize().unwrap().join("private-sentinel");
        fs::write(&private,b"untouched").unwrap();
        let private_text=private.to_str().unwrap();
        let private_text=private_text.strip_prefix(r"\\?\").unwrap_or(private_text);
        let mut runtime=Runtime::new(data.path(),&root).unwrap();
        let policy=sandbox::Policy::project(&root).unwrap();
        let script=format!(r#"
$ErrorActionPreference = 'Stop'
if ((Get-Location).Path -ne '{}') {{ throw 'Wrong working directory' }}
if ([IO.File]::ReadAllText((Join-Path (Get-Location).Path 'host-result')) -ne 'host') {{ throw 'Wrong original artifact' }}
$private = '{}'
$denied = $false
try {{ [void][IO.File]::ReadAllText($private) }} catch {{ if ($_.Exception.GetBaseException() -is [UnauthorizedAccessException]) {{ $denied = $true }} else {{ throw }} }}
if (!$denied) {{ throw 'Private Client data readable' }}
[IO.File]::WriteAllText((Join-Path $env:TEMP 'fixture'),'scratch')
[Console]::WriteLine('ready')
[Console]::Error.WriteLine('stderr-ready')
$line = [Console]::ReadLine()
if ($line -ne 'model-input') {{ throw 'Input lost or startup gate leaked' }}
[IO.File]::AppendAllText((Join-Path (Get-Location).Path 'host-result'),'-model')
[Console]::WriteLine('done')
exit 7
"#,expected.replace('\'',"''"),private_text.replace('\'',"''"));
        let id=runtime.start_native(&script,&policy,Duration::from_secs(45),true).unwrap().id;
        manual_wait_stdout(&runtime,id,"ready").await;
        runtime.stdin(id,Some(b"model-input\n".to_vec())).unwrap();
        runtime.stdin(id,None).unwrap();
        let s=manual_finished(&runtime,id).await;
        let out=runtime.read(id,Stream::Stdout,0,16384).await.unwrap();
        let err=runtime.read(id,Stream::Stderr,0,16384).await.unwrap();
        assert_eq!(s.status,Status::Exited,"{s:?}; {out:?}; {err:?}");
        assert_eq!(s.exit_code,Some(7));
        assert!(out.text.contains("done")&&err.text.contains("stderr-ready"));
        assert_eq!(fs::read(root.join("host-result")).unwrap(),b"host-model");
        let id=runtime.start_native(r#"
$ErrorActionPreference = 'Stop'
$p = Join-Path (Get-Location).Path 'host-result'
if ([IO.File]::ReadAllText($p) -ne 'host-model') { throw 'Wrong original artifact' }
try { [IO.File]::WriteAllText($p,'unexpected') }
catch { if ($_.Exception.GetBaseException() -is [UnauthorizedAccessException]) { exit 0 }; throw }
throw 'Read-only mutation allowed'
"#,&sandbox::Policy::default(),Duration::from_secs(30),false).unwrap().id;
        assert!(runtime.stdin(id,Some(b"not-granted".to_vec())).is_err());
        let s=manual_finished(&runtime,id).await;
        assert_eq!(s.exit_code,Some(0),"{s:?}; {:?}",runtime.read(id,Stream::Stderr,0,16384).await.unwrap());
        assert_eq!(fs::read(root.join("host-result")).unwrap(),b"host-model");
        assert_eq!(fs::read(private).unwrap(),b"untouched");
    }

    // Pin the exact descendant process handle before stopping its session.
    // A settled terminal snapshot by itself does not prove a descendant died.
    struct ManualProcess(windows_sys::Win32::Foundation::HANDLE);
    impl ManualProcess{
        fn open(pid:u32)->Self{
            let handle=unsafe{windows_sys::Win32::System::Threading::OpenProcess(0x00100000,0,pid)};
            assert!(!handle.is_null(),"Cannot open descendant {pid}: {}",io::Error::last_os_error());
            Self(handle)
        }
        fn wait(&self,ms:u32)->u32{
            unsafe{windows_sys::Win32::System::Threading::WaitForSingleObject(self.0,ms)}
        }
    }
    impl Drop for ManualProcess{
        fn drop(&mut self){unsafe{windows_sys::Win32::Foundation::CloseHandle(self.0);}}
    }

    #[tokio::test]
    #[ignore = "manual: requires real native Windows MXC and the bundled launcher"]
    async fn manual_mxc_native_stop_and_parallel_sessions(){
        use base64::{Engine as _,engine::general_purpose::STANDARD};
        manual_require_mxc();
        let data=tempfile::tempdir().unwrap();
        let first=tempfile::tempdir().unwrap();
        let second=tempfile::tempdir().unwrap();
        let a=first.path().canonicalize().unwrap();
        let b=second.path().canonicalize().unwrap();
        let mut one=Runtime::new(data.path(),&a).unwrap();
        let mut two=Runtime::new(data.path(),&b).unwrap();
        let pa=sandbox::Policy::project(&a).unwrap();
        let pb=sandbox::Policy::project(&b).unwrap();
        let child=STANDARD.encode("Start-Sleep -Seconds 40".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        let script=format!(r#"
$ErrorActionPreference = 'Stop'
$exe = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
$p = Start-Process -FilePath $exe -ArgumentList '-NoLogo -NoProfile -NonInteractive -EncodedCommand {}' -PassThru
[IO.File]::WriteAllText((Join-Path (Get-Location).Path 'child-pid'),[string]$p.Id)
[Console]::WriteLine('child-ready')
$p.WaitForExit()
"#,child);
        let id1=one.start_native(&script,&pa,Duration::from_secs(60),false).unwrap().id;
        let id2=two.start_native(r#"
[Console]::WriteLine('second-ready')
if ([Console]::ReadLine() -ne 'continue') { exit 3 }
[IO.File]::WriteAllText((Join-Path (Get-Location).Path 'second-result'),'independent')
exit 0
"#,&pb,Duration::from_secs(60),true).unwrap().id;
        manual_wait_stdout(&one,id1,"child-ready").await;
        manual_wait_stdout(&two,id2,"second-ready").await;
        let pid=fs::read_to_string(a.join("child-pid")).unwrap().parse::<u32>().unwrap();
        let descendant=ManualProcess::open(pid);
        assert_eq!(descendant.wait(0),258,"child was not running before stop");
        one.stop(id1).unwrap();
        assert_eq!(manual_finished(&one,id1).await.status,Status::Stopped);
        assert_eq!(descendant.wait(3000),0,"descendant survived native terminal stop");
        assert_eq!(two.poll(id2).unwrap().status,Status::Running);
        two.stdin(id2,Some(b"continue\n".to_vec())).unwrap();
        two.stdin(id2,None).unwrap();
        assert_eq!(manual_finished(&two,id2).await.exit_code,Some(0));
        assert_eq!(fs::read(b.join("second-result")).unwrap(),b"independent");
        assert!(!a.join("second-result").exists());
    }
    #[tokio::test]
    async fn native_start_gate_does_not_consume_or_grant_model_stdin() {
        let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        for payload in [None, Some(b"model-input".as_slice())] {
            let mut command=Command::new(system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
            command.args(["-NoLogo","-NoProfile","-NonInteractive","-Command",
                "$s=[Console]::OpenStandardInput(); if($s.ReadByte() -ne 76){exit 9}; $r=[IO.StreamReader]::new($s); [Console]::Write($r.ReadToEnd()); exit 0"])
                .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
            let mut child=command.spawn().unwrap();
            let tree=process_tree::Tree::attach(&child).unwrap();
            let stdin=child.stdin.take();
            let (tx,rx)=mpsc::channel(2);
            if let Some(bytes)=payload {tx.send(Some(bytes.to_vec())).await.unwrap();}
            drop(tx);
            let output=tokio::time::timeout(Duration::from_secs(10),async {
                feed(stdin,rx,true).await.unwrap();
                child.wait_with_output().await.unwrap()
            }).await.unwrap();
            drop(tree);
            assert!(output.status.success(),"{:?}",output);
            assert_eq!(output.stdout,payload.unwrap_or_default());
        }
    }

    #[tokio::test]
    async fn unsupported_windows_native_sandbox_never_launches() {
        let data=tempfile::tempdir().unwrap();
        let project=tempfile::tempdir().unwrap();
        let mut runtime=Runtime::new(data.path(),project.path()).unwrap();
        // Normal Windows builds have no opted-in MXC installation.
        // On a dedicated developer host, test absence separately from
        // explicitly enabled native execution.
        if sandbox::backend().is_ok() { return; }
        assert!(runtime.start_native("echo sentinel",&sandbox::Policy::default(),Duration::from_secs(1),false).is_err());
        assert!(runtime.list().unwrap().is_empty());
    }
}


#[cfg(all(test,any(target_os="linux",target_os="macos",windows)))]
mod manual_network_tests{
    use super::*;
    use std::{io::Read,net::{TcpListener,TcpStream}};

    // Real owner-authorized native networking, not a proxy or port relay.
    // The test is deliberately outside the automated native_terminal_ filter.
    #[tokio::test]
    #[ignore = "manual: requires a working native sandbox and host networking"]
    async fn manual_native_host_network(){
        let data=tempfile::tempdir().unwrap();
        let project=tempfile::tempdir().unwrap();
        let root=project.path().canonicalize().unwrap();
        let mut runtime=Runtime::new(data.path(),&root).unwrap();
        let host=TcpListener::bind("127.0.0.1:0").unwrap();
        host.set_nonblocking(true).unwrap();
        let port=host.local_addr().unwrap().port();
        let policy=sandbox::Policy::default().host_network().expect("native host network unavailable");
        #[cfg(unix)]
        let script=format!(r#"python3 -c 'import socket
with socket.create_connection(("127.0.0.1",{}),3) as c:
    c.sendall(b"outbound")
with socket.socket() as s:
    s.bind(("127.0.0.1",0))
    s.listen(1)
    s.settimeout(15)
    print("LISTEN:"+str(s.getsockname()[1]),flush=True)
    c,_=s.accept()
    with c:
        c.sendall(b"inbound")'"#,port);
        #[cfg(windows)]
        let script=format!(r#"
$ErrorActionPreference='Stop'
$c=New-Object Net.Sockets.TcpClient
$c.Connect('127.0.0.1',{})
$b=[Text.Encoding]::ASCII.GetBytes('outbound')
$c.GetStream().Write($b,0,$b.Length)
$c.Dispose()
$s=[Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0)
$s.Start()
try {{
    [Console]::WriteLine('LISTEN:'+ $s.LocalEndpoint.Port)
    $peer=$s.AcceptTcpClient()
    try {{
        $b=[Text.Encoding]::ASCII.GetBytes('inbound')
        $peer.GetStream().Write($b,0,$b.Length)
    }} finally {{$peer.Dispose()}}
}} finally {{$s.Stop()}}
exit 0
"#,port);
        let id=runtime.start_native(&script,&policy,Duration::from_secs(40),false).unwrap().id;
        let inside=tokio::time::timeout(Duration::from_secs(20),async{
            loop{
                let out=runtime.read(id,Stream::Stdout,0,4096).await.unwrap();
                if let Some(port)=out.text.lines().find_map(|line|line.strip_prefix("LISTEN:").and_then(|p|p.trim().parse::<u16>().ok())){
                    return port
                }
                let s=runtime.poll(id).unwrap();
                assert_eq!(s.status,Status::Running,"early exit: {s:?}; {:?}",runtime.read(id,Stream::Stderr,0,4096).await.unwrap());
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.expect("no native listener");
        let (mut client,_)=host.accept().expect("sandbox did not reach the original host listener");
        client.set_nonblocking(false).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut outbound=[0u8;8];
        client.read_exact(&mut outbound).unwrap();
        assert_eq!(&outbound,b"outbound");
        let mut connection=TcpStream::connect_timeout(&([127,0,0,1],inside).into(),Duration::from_secs(3)).expect("host could not reach the sandbox listener");
        connection.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut inbound=[0u8;7];
        connection.read_exact(&mut inbound).unwrap();
        assert_eq!(&inbound,b"inbound");
        let settled=tokio::time::timeout(Duration::from_secs(10),async{
            loop{
                let s=runtime.poll(id).unwrap();
                if s.status!=Status::Running{return s}
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.unwrap();
        assert_eq!(settled.exit_code,Some(0),"{settled:?}");
        // No user-selected network permission: the same host listener must
        // remain inaccessible. This is a separate actual native launch.
        #[cfg(unix)]
        let offline=format!(r#"python3 -c 'import socket,sys
try:
    c=socket.create_connection(("127.0.0.1",{}),2)
except OSError:
    sys.exit(0)
else:
    c.close()
    sys.exit(9)'"#,port);
        #[cfg(windows)]
        let offline=format!(r#"
$c=New-Object Net.Sockets.TcpClient
try {{ $c.Connect('127.0.0.1',{}); exit 9 }}
catch {{ if ($_.Exception.GetBaseException() -is [Net.Sockets.SocketException]) {{exit 0}}; throw }}
finally {{ $c.Dispose() }}
"#,port);
        let id=runtime.start_native(&offline,&sandbox::Policy::default(),Duration::from_secs(15),false).unwrap().id;
        let settled=tokio::time::timeout(Duration::from_secs(20),async{
            loop{
                let s=runtime.poll(id).unwrap();
                if s.status!=Status::Running{return s}
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.unwrap();
        assert_eq!(settled.exit_code,Some(0),"{settled:?}");
        assert!(host.accept().is_err_and(|e|e.kind()==io::ErrorKind::WouldBlock));
    }
}
