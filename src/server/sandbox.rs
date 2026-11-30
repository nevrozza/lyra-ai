//! Cross-platform sandbox interface. The first backend runs a disposable
//! Linux container on the workspace device. Never fall back to a host shell.
use std::{
    fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};

const SNAPSHOT_BYTES: u64 = 128 * 1024 * 1024;
const SNAPSHOT_ENTRIES: usize = 20_000;
const OUTPUT_LIMIT: usize = 32 * 1024;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(15);

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

pub(super) struct Sandbox {
    docker: PathBuf,
    endpoint: String,
    image: String,
}

impl Sandbox {
    pub(super) fn new(docker: PathBuf, endpoint: String, image: String) -> io::Result<Self> {
        if !docker.is_absolute() || !docker.is_file() {
            return Err(invalid("Sandbox Docker executable must be an existing absolute path"));
        }
        let local = if cfg!(windows) {
            matches!(endpoint.as_str(), "npipe:////./pipe/docker_engine" | "npipe:////./pipe/dockerDesktopLinuxEngine")
        } else {
            endpoint.strip_prefix("unix://").is_some_and(|path| Path::new(path).is_absolute())
        };
        if !local { return Err(invalid("Sandbox requires a locally configured Docker socket/pipe, not TCP or SSH")); }
        if !image.strip_prefix("sha256:").is_some_and(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err(invalid("Sandbox requires a preinstalled immutable Docker image ID (sha256:...)"));
        }
        Ok(Self { docker, endpoint, image })
    }

    fn command(&self, config: &Path) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(&self.docker);
        // Never inherit a remote context, proxy configuration or client headers.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().to_ascii_uppercase().starts_with("DOCKER_") {
                command.env_remove(key);
            }
        }
        command.arg("--config").arg(config).arg("--host").arg(&self.endpoint)
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    }

    async fn control(&self, config: &Path, args: &[&str]) -> io::Result<Output> {
        capture(self.command(config).args(args), CONTROL_TIMEOUT).await
    }

    pub(super) fn run(&self, root: &Path, script: &str) -> io::Result<Value> {
        if script.trim().is_empty() || script.len() > 4000 || script.contains('\0') {
            return Err(invalid("Expected a nonempty sandbox command (max 4000 bytes)"));
        }
        // The entire command path runs on the Node, never the compute server.
        tokio::runtime::Builder::new_current_thread().enable_all().build()?
            .block_on(self.run_inner(root, script))
    }

    async fn run_inner(&self, root: &Path, script: &str) -> io::Result<Value> {
        let base = std::path::absolute(crate::data_directory().join("sandbox-snapshots"))?;
        fs::create_dir_all(&base)?;
        // A killed Node or unreachable daemon can leave a running container.
        // Do not start another check until the owner verifies/removes the old
        // container and its private staging directory. Never prune globally.
        for entry in fs::read_dir(&base)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with("lyra-check-") {
                return Err(io::Error::other(format!("SANDBOX_CLEANUP_UNCONFIRMED: inspect previous container and staging {}", entry.path().display())));
            }
        }
        let stage = tempfile::Builder::new().prefix("lyra-check-").tempdir_in(&base)?;
        let config = stage.path().join("docker-config");
        let snapshot = stage.path().join("snapshot");
        fs::create_dir(&config)?;
        fs::create_dir(&snapshot)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&snapshot, fs::Permissions::from_mode(0o755))?;
        }
        let info = self.control(&config, &["info", "--format",
            r#"{"os":{{json .OSType}},"security":{{json .SecurityOptions}},"memory":{{json .MemoryLimit}},"swap":{{json .SwapLimit}},"cpu":{{json .CpuCfsQuota}},"pids":{{json .PidsLimit}}}"#]).await?;
        if !info.success() {
            return Err(invalid("SANDBOX_UNAVAILABLE: a working local Linux-container engine is required"));
        }
        let info: Value = serde_json::from_str(info.stdout.trim())?;
        if info["os"] != "linux"
            || !["memory", "swap", "cpu", "pids"].iter().all(|key| info[*key].as_bool() == Some(true))
            || !info["security"].as_array().is_some_and(|options| options.iter().any(|option|
                option.as_str().is_some_and(|option| option.starts_with("name=seccomp") && !option.contains("unconfined"))))
        {
            return Err(invalid("SANDBOX_UNAVAILABLE: Linux seccomp and enforced CPU/memory/swap/PID limits are required"));
        }
        let image = self.control(&config, &["image", "inspect", "--format", "{{json .Config.Volumes}}", &self.image]).await?;
        if !image.success() || !serde_json::from_str::<Value>(image.stdout.trim())
            .is_ok_and(|value| value.is_null() || value.as_object().is_some_and(|map| map.is_empty()))
        {
            return Err(invalid("SANDBOX_UNAVAILABLE: image missing or declares persistent volumes"));
        }
        let stats = make_snapshot(root, &snapshot)?;
        let mount_path = snapshot.to_str().ok_or_else(|| invalid("Sandbox path is not UTF-8"))?;
        // --mount uses CSV syntax. Never let a filesystem name inject options.
        if mount_path.contains([',', '"', '\r', '\n']) {
            return Err(invalid("Sandbox staging path cannot be safely represented as a mount"));
        }
        let mount = format!("type=bind,source={mount_path},target=/input,readonly");
        let name = stage.path().file_name().and_then(|name| name.to_str())
            .ok_or_else(|| invalid("Invalid sandbox ID"))?.to_owned();
        // Fixed arguments only. The untrusted script is a single positional
        // argument consumed inside the container; it is never a Docker option.
        let mut create = self.command(&config);
        create.args(["create", "--name", &name, "--pull=never",
            "--network=none", "--ipc=private", "--read-only",
            "--cap-drop=ALL", "--security-opt=no-new-privileges=true",
            "--user=65534:65534", "--pids-limit=128", "--memory=4g",
            "--memory-swap=4g", "--cpus=2", "--ulimit", "nofile=1024:1024",
            "--no-healthcheck", "--log-driver=none", "--restart=no", "--label", "org.lyra.sandbox=workspace-check",
            "--tmpfs", "/tmp:rw,exec,nosuid,nodev,size=2g,mode=1777",
            "--mount", &mount, "--env", "HOME=/tmp/home", "--env", "TMPDIR=/tmp",
            "--workdir", "/tmp", "--entrypoint", "/bin/sh", &self.image,
            "-c", "set -eu; mkdir -p /tmp/home /tmp/work; cp -R /input/. /tmp/work/; chmod -R u+rwX /tmp/work; cd /tmp/work; exec /bin/sh -c \"$1\"", "lyra-check", script]);
        let created = capture(&mut create, CONTROL_TIMEOUT).await;
        let result = match created {
            Ok(output) if output.success() => {
                self.start_check(&config, &name).await
            }
            Ok(output) => Err(io::Error::other(format!("SANDBOX_UNAVAILABLE: {}", output.stderr))),
            Err(error) => Err(error),
        };
        // Killing the client is not sufficient to stop a Docker container.
        // Remove the known unique container, including any anonymous volumes.
        // Never issue a global prune or remove a caller-selected ID.
        let cleanup = self.control(&config, &["rm", "--force", "--volumes", &name]).await;
        if !cleanup.as_ref().is_ok_and(Output::success) {
            // Keep the staging directory while daemon state is uncertain.
            // A future operator can clean this exact container and snapshot.
            let retained = stage.keep();
            return Err(io::Error::other(format!("SANDBOX_CLEANUP_UNCONFIRMED: inspect container {name} and staging {}", retained.display())));
        }
        let output = result?;
        Ok(json!({
            "status": if output.timed_out { "timeout" } else { "exited" },
            "exit_code": output.exit_code,
            "stdout": output.stdout,
            "stderr": output.stderr,
            "output_truncated": output.truncated,
            "backend": "docker-linux",
            "workspace": "disposable snapshot; all command changes discarded",
            "snapshot_files": stats.files,
            "snapshot_bytes": stats.bytes,
            "excluded_directories": stats.excluded,
            "network": false,
        }))
    }

    async fn start_check(&self, config: &Path, name: &str) -> io::Result<Output> {
        let mut output = capture(self.command(config).args(["start", "--attach", name]), COMMAND_TIMEOUT).await?;
        if output.timed_out { return Ok(output); }
        // Confirm the container actually ran and exited. A Docker client
        // exit code alone is not proof of the check's outcome.
        let state = self.control(config, &["container", "inspect", "--format", "{{json .State}}", name]).await?;
        if !state.success() { return Err(invalid("Sandbox container state could not be verified")); }
        let state: Value = serde_json::from_str(state.stdout.trim())?;
        if state["Status"] != "exited" || state["Running"] != false
            || state["Error"].as_str().is_none_or(|error| !error.is_empty()) {
            return Err(invalid("Sandbox command did not reach a verified exited state"));
        }
        let exit = state["ExitCode"].as_i64().and_then(|code| i32::try_from(code).ok())
            .ok_or_else(|| invalid("Sandbox exit code unavailable"))?;
        if output.exit_code != Some(0) && output.exit_code != Some(exit) {
            return Err(invalid("Sandbox client and container exit codes disagree"));
        }
        output.exit_code = Some(exit);
        Ok(output)
    }
}

#[derive(Default)]
struct Snapshot {
    entries: usize,
    files: usize,
    bytes: u64,
    excluded: usize,
}

fn make_snapshot(root: &Path, target: &Path) -> io::Result<Snapshot> {
    let mut stats = Snapshot::default();
    let deadline = Instant::now() + Duration::from_secs(20);
    copy_directory(root, root, target, 0, deadline, &mut stats)?;
    Ok(stats)
}

fn copy_directory(root: &Path, source: &Path, target: &Path, depth: usize, deadline: Instant, stats: &mut Snapshot) -> io::Result<()> {
    if depth > 64 { return Err(invalid("Sandbox snapshot nesting limit")); }
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        stats.entries += 1;
        if stats.entries > SNAPSHOT_ENTRIES || Instant::now() > deadline {
            return Err(invalid("Sandbox snapshot exceeds entry/time budget"));
        }
        let name = entry.file_name();
        let lower = name.to_string_lossy().to_ascii_lowercase();
        if matches!(lower.as_str(), ".git" | ".gradle" | "node_modules" | "target") {
            stats.excluded += 1;
            continue;
        }
        let kind = entry.file_type()?;
        let source = entry.path();
        let relative = source.strip_prefix(root).map_err(|_| invalid("Snapshot path escaped root"))?;
        let source = super::projects::write_scope::resolve(root, relative, kind.is_dir())?;
        let target = target.join(name);
        if kind.is_symlink() { return Err(invalid("Sandbox snapshot refuses symlinks; use a plain scratch workspace")); }
        if kind.is_dir() {
            fs::create_dir(&target)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&target, fs::Permissions::from_mode(0o755))?;
            }
            copy_directory(root, &source, &target, depth + 1, deadline, stats)?;
        } else if kind.is_file() {
            let mut input = fs::File::open(&source)?;
            let metadata = input.metadata()?;
            if !metadata.is_file() { return Err(invalid("Snapshot source changed type")); }
            let remaining = SNAPSHOT_BYTES.saturating_sub(stats.bytes);
            if metadata.len() > remaining { return Err(invalid("Sandbox snapshot exceeds 128 MiB")); }
            let mut output = fs::OpenOptions::new().write(true).create_new(true).open(&target)?;
            let copied = io::copy(&mut Read::by_ref(&mut input).take(remaining + 1), &mut output)?;
            if copied > remaining { return Err(invalid("Sandbox snapshot exceeds 128 MiB")); }
            output.flush()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let executable = metadata.permissions().mode() & 0o111 != 0;
                fs::set_permissions(&target, fs::Permissions::from_mode(if executable { 0o755 } else { 0o644 }))?;
            }
            stats.bytes += copied;
            stats.files += 1;
        } else {
            return Err(invalid("Sandbox snapshot refuses special files"));
        }
    }
    Ok(())
}

struct Output {
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
    truncated: bool,
    timed_out: bool,
}

impl Output {
    fn success(&self) -> bool { !self.timed_out && self.exit_code == Some(0) }
}

async fn drain(mut stream: impl AsyncRead + Unpin) -> io::Result<(Vec<u8>, bool)> {
    let mut output = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; 8192];
    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 { break; }
        let keep = n.min(OUTPUT_LIMIT.saturating_sub(output.len()));
        output.extend_from_slice(&chunk[..keep]);
        truncated |= keep < n;
    }
    Ok((output, truncated))
}

async fn capture(command: &mut tokio::process::Command, duration: Duration) -> io::Result<Output> {
    let mut child = command.spawn()?;
    let stdout = child.stdout.take().ok_or_else(|| invalid("Missing Docker stdout"))?;
    let stderr = child.stderr.take().ok_or_else(|| invalid("Missing Docker stderr"))?;
    let result = tokio::time::timeout(duration, async {
        tokio::try_join!(child.wait(), drain(stdout), drain(stderr))
    }).await;
    match result {
        Ok(result) => {
            let (status, (stdout, out_cut), (stderr, err_cut)) = result?;
            Ok(Output { exit_code: status.code(), stdout: String::from_utf8_lossy(&stdout).into_owned(),
                stderr: String::from_utf8_lossy(&stderr).into_owned(), truncated: out_cut || err_cut, timed_out: false })
        }
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            Ok(Output { exit_code: None, stdout: String::new(), stderr: "Sandbox operation timed out".into(), truncated: true, timed_out: true })
        }
    }
}
