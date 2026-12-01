//! Explicit local-owner provisioning of a separate Windows compute runtime.
//! Nothing here is callable through Compute-only MCP. The installed Node/npm
//! and the selected official npm package are trusted installation inputs.
use std::{io, path::PathBuf};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Installed {
    pub(super) root: PathBuf,
    pub(super) entry: PathBuf,
    pub(super) version: String,
}

pub(super) fn supported() -> bool { cfg!(windows) }

fn selection_path() -> PathBuf { crate::data_directory().join("managed-compute-runtime.json") }

pub(super) fn last() -> Option<Installed> {
    if !supported() { return None; }
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(selection_path()).ok()?.take(16385).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 16384 { return None; }
    let selected: Installed = serde_json::from_slice(&bytes).ok()?;
    super::compute_worker::Runtime::new(selected.root.clone(), selected.entry.clone()).ok()?;
    Some(selected)
}

pub(super) async fn install(version: String) -> io::Result<Installed> {
    #[cfg(windows)]
    {
        let installed = windows::install(version).await?;
        crate::storage::write_json_pretty(&selection_path(), &installed)?;
        Ok(installed)
    }
    #[cfg(not(windows))]
    {
        let _ = version;
        Err(io::Error::other("Managed runtime preparation is currently available on Windows only"))
    }
}

#[cfg(windows)]
mod windows {
    use super::Installed;
    use std::{env, fs, io::{self, Read}, os::windows::fs::MetadataExt,
        path::{Component, Path, PathBuf}, process::Stdio, time::Duration};
    use serde_json::Value;
    use tokio::process::Command;

    const PACKAGE: &str = "@earendil-works/pi-coding-agent";
    const REGISTRY: &str = "https://registry.npmjs.org/";
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    const JSON_LIMIT: u64 = 16 * 1024 * 1024;

    fn error(message: impl Into<String>) -> io::Error { io::Error::other(message.into()) }

    fn plain(path: &Path, directory: bool) -> io::Result<()> {
        let meta = fs::symlink_metadata(path)?;
        if meta.file_attributes() & 0x400 != 0
            || if directory { !meta.is_dir() } else { !meta.is_file() } {
            return Err(error("Unexpected reparse point or file type in managed runtime"));
        }
        Ok(())
    }

    fn version_ok(version: &str) -> bool {
        let parts: Vec<_> = version.split('.').collect();
        version.len() <= 32 && parts.len() == 3 && parts.iter().all(|part|
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
            && (part.len() == 1 || !part.starts_with('0')))
    }

    fn find_node() -> io::Result<(PathBuf, PathBuf)> {
        let mut candidates = Vec::new();
        if let Some(program_files) = env::var_os("ProgramFiles") {
            candidates.push(PathBuf::from(program_files).join("nodejs"));
        }
        if let Some(local) = env::var_os("LOCALAPPDATA") {
            candidates.push(PathBuf::from(local).join("pi-node/current"));
        }
        if let Some(path) = env::var_os("PATH") {
            candidates.extend(env::split_paths(&path).filter(|path| path.is_absolute()));
        }
        for directory in candidates {
            let node = directory.join("node.exe");
            let npm = directory.join("node_modules/npm/bin/npm-cli.js");
            if let (Ok(node), Ok(npm)) = (node.canonicalize(), npm.canonicalize()) {
                if node.is_file() && npm.is_file() {
                    return Ok((node, npm));
                }
            }
        }
        Err(error("Could not find installed Node.js with its npm CLI. Install official Node.js (22.19 or newer), restart Lyra, and try again. No system installation was changed."))
    }

    fn system() -> io::Result<PathBuf> {
        let root = env::var_os("SystemRoot").map(PathBuf::from)
            .ok_or_else(|| error("Missing Windows SystemRoot"))?;
        if !root.is_absolute() { return Err(error("Invalid Windows SystemRoot")); }
        Ok(root)
    }

    fn clean_command(executable: &Path, system: &Path, home: &Path) -> Command {
        let mut command = Command::new(executable);
        command.env_clear()
            .env("SystemRoot", system).env("WINDIR", system)
            .env("HOME", home).env("USERPROFILE", home)
            .env("APPDATA", home).env("LOCALAPPDATA", home)
            .env("TEMP", home).env("TMP", home)
            .env("PATH", system.join("System32"))
            .stdin(Stdio::null()).kill_on_drop(true).creation_flags(CREATE_NO_WINDOW);
        command
    }

    fn read_json(path: &Path) -> io::Result<Value> {
        plain(path, false)?;
        let mut bytes = Vec::new();
        fs::File::open(path)?.take(JSON_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > JSON_LIMIT { return Err(error("Runtime package metadata too large")); }
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn check_tree(root: &Path) -> io::Result<()> {
        let mut pending = vec![root.to_path_buf()];
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
        let mut count = 0usize;
        let mut total_bytes = 0u64;
        while let Some(dir) = pending.pop() {
            plain(&dir, true)?;
            for item in fs::read_dir(dir)? {
                let item = item?;
                count += 1;
                if count > 250_000 { return Err(error("Runtime contains too many entries")); }
                let metadata = fs::symlink_metadata(item.path())?;
                if metadata.file_attributes() & 0x400 != 0 || (!metadata.is_file() && !metadata.is_dir()) {
                    return Err(error("Managed runtime contains a reparse point or special file"));
                }
                if metadata.is_dir() { pending.push(item.path()); }
                else {
                    total_bytes = total_bytes.saturating_add(metadata.len());
                    if total_bytes > 4 * 1024 * 1024 * 1024 {
                        return Err(error("Managed runtime exceeds 4 GiB"));
                    }
                    // Recursive ACL changes must never touch a file sharing
                    // an inode with another location outside this runtime.
                    let file = fs::File::open(item.path())?;
                    let mut info = BY_HANDLE_FILE_INFORMATION::default();
                    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if info.nNumberOfLinks != 1 || info.dwFileAttributes & 0x400 != 0 {
                        return Err(error("Managed runtime contains a hardlinked or redirected file"));
                    }
                }
            }
        }
        Ok(())
    }

    async fn run(command: &mut Command, log: &Path, timeout: Duration, label: &str) -> io::Result<()> {
        let mut file = fs::OpenOptions::new().create(true).append(true).open(log)?;
        use std::io::Write;
        writeln!(file, "\n--- {label} ---")?;
        command.stdout(Stdio::from(file.try_clone()?)).stderr(Stdio::from(file));
        let mut child = command.spawn()?;
        let status = match tokio::time::timeout(timeout, child.wait()).await {
            Ok(result) => result?,
            Err(_) => {
                let _ = child.kill().await;
                return Err(error(format!("{label} timed out. See local log: {}", log.display())));
            }
        };
        if !status.success() {
            return Err(error(format!("{label} failed ({status}). See local log: {}", log.display())));
        }
        Ok(())
    }

    fn verify_lock(root: &Path) -> io::Result<()> {
        let lock = read_json(&root.join("package-lock.json"))?;
        let packages = lock["packages"].as_object().ok_or_else(|| error("Missing npm lockfile package table"))?;
        for (name, value) in packages {
            if name.is_empty() { continue; }
            if value["link"] == true
                || !value["resolved"].as_str().is_some_and(|url| url.starts_with(REGISTRY))
                || !value["integrity"].as_str().is_some_and(|integrity| integrity.starts_with("sha512-") || integrity.starts_with("sha1-")) {
                return Err(error("Runtime dependency is not an integrity-pinned npm registry package"));
            }
        }
        Ok(())
    }

    pub(super) async fn install(version: String) -> io::Result<Installed> {
        if version != "latest" && !version_ok(&version) {
            return Err(error("Choose latest or an exact stable Pi version (major.minor.patch)"));
        }
        let (node, npm) = find_node()?;
        let system = system()?;
        let data = crate::data_directory();
        fs::create_dir_all(&data)?;
        let data = data.canonicalize()?;
        // Never install into the private Lyra data directory or a user-selected
        // project. Only a fixed sibling receives AppContainer read access.
        let parent = data.parent().ok_or_else(|| error("Missing local application data parent"))?;
        let runtimes = parent.join("LyraAI-runtime");
        match fs::create_dir(&runtimes) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        plain(&runtimes, true)?;
        let runtimes = runtimes.canonicalize()?;
        if runtimes.parent() != Some(parent) { return Err(error("Managed runtime directory was redirected")); }

        let scratch = tempfile::Builder::new().prefix("runtime-install-").tempdir_in(&data)?;
        let staged = tempfile::Builder::new().prefix("install-").tempdir_in(&runtimes)?;
        let log = data.join("compute-runtime-install.log");
        match fs::symlink_metadata(&log) {
            Ok(_) => { plain(&log, false)?; fs::remove_file(&log)?; }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        fs::OpenOptions::new().write(true).create_new(true).open(&log)?;
        let user_config = scratch.path().join("user.npmrc");
        let global_config = scratch.path().join("global.npmrc");
        fs::write(&user_config, "")?;
        fs::write(&global_config, "")?;
        fs::write(staged.path().join("package.json"),
            serde_json::to_vec(&serde_json::json!({"name":"lyra-managed-runtime","private":true,"version":"1.0.0",
                "dependencies":{(PACKAGE):version}}))?)?;
        let mut npm_command = clean_command(&node, &system, scratch.path());
        npm_command.arg(&npm).current_dir(staged.path())
            .arg("--userconfig").arg(&user_config).arg("--globalconfig").arg(&global_config)
            .arg("--cache").arg(scratch.path().join("cache"))
            .arg("--prefix").arg(staged.path())
            .args(["--registry", REGISTRY, "--strict-ssl=true", "--global=false", "--ignore-scripts", "--no-bin-links", "--no-audit",
                "--no-fund", "--omit=dev", "--engine-strict", "--loglevel=warn",
                "--fetch-retries=1", "--fetch-timeout=60000", "install", "--package-lock-only"]);
        run(&mut npm_command, &log, Duration::from_secs(300), "Resolve official Pi dependencies").await?;
        verify_lock(staged.path())?;
        let mut install = clean_command(&node, &system, scratch.path());
        install.arg(&npm).current_dir(staged.path())
            .arg("--userconfig").arg(&user_config).arg("--globalconfig").arg(&global_config)
            .arg("--cache").arg(scratch.path().join("cache"))
            .arg("--prefix").arg(staged.path())
            .args(["--registry", REGISTRY, "--strict-ssl=true", "--global=false", "--ignore-scripts", "--no-bin-links", "--no-audit",
                "--no-fund", "--omit=dev", "--engine-strict", "--loglevel=warn",
                "--fetch-retries=1", "--fetch-timeout=60000", "ci"]);
        run(&mut install, &log, Duration::from_secs(600), "Install locked Pi runtime").await?;
        verify_lock(staged.path())?;

        let package_dir = PathBuf::from("node_modules").join(PACKAGE);
        let package = read_json(&staged.path().join(&package_dir).join("package.json"))?;
        let installed = package["version"].as_str().filter(|v| version_ok(v))
            .ok_or_else(|| error("Invalid installed Pi version"))?.to_owned();
        let lock = read_json(&staged.path().join("package-lock.json"))?;
        if package["name"] != PACKAGE || lock["packages"][format!("node_modules/{PACKAGE}")]["version"].as_str() != Some(installed.as_str())
            || (version != "latest" && version != installed) {
            return Err(error("Installed Pi package identity/version mismatch"));
        }
        let bin = package["bin"].as_str().or_else(|| package["bin"]["pi"].as_str())
            .ok_or_else(|| error("Installed Pi does not declare a CLI entrypoint"))?;
        let bin = Path::new(bin.strip_prefix("./").unwrap_or(bin));
        if bin.as_os_str().is_empty() || bin.components().any(|part| !matches!(part, Component::Normal(_))) {
            return Err(error("Unsafe Pi CLI entrypoint"));
        }
        let entry = package_dir.join(bin);
        plain(&staged.path().join(&entry), false)?;
        let scan_root = staged.path().to_path_buf();
        let executable = scan_root.join("node.exe");
        // Never follow an unexpected destination or overwrite any existing
        // entry, even inside the fresh installation tree.
        let mut source = fs::File::open(&node)?;
        let mut destination = fs::OpenOptions::new().write(true).create_new(true).open(executable)?;
        io::copy(&mut source, &mut destination)?;
        destination.sync_all()?;
        drop(destination);
        tokio::task::spawn_blocking(move || check_tree(&scan_root))
            .await.map_err(io::Error::other)??;

        // Use the documented AppContainer RX grant only on this newly created
        // tree. No broad grants on Lyra data, home, models or projects.
        let mut acl = clean_command(&system.join("System32/icacls.exe"), &system, scratch.path());
        acl.current_dir(staged.path()).arg(staged.path())
            .args(["/grant:r", "*S-1-15-2-1:(OI)(CI)RX", "/T", "/Q"]);
        run(&mut acl, &log, Duration::from_secs(180), "Grant runtime AppContainer read/execute").await?;
        super::super::compute_worker::Runtime::new(staged.path().to_path_buf(), entry.clone())?;
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|e| error(e.to_string()))?;
        let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let final_root = runtimes.join(format!("pi-{installed}-{suffix}"));
        // Same-volume publish of a new immutable selection, never overwrite
        // a runtime referenced by a previously saved profile.
        if final_root.exists() { return Err(error("Managed runtime destination already exists")); }
        fs::rename(staged.path(), &final_root)?;
        super::super::compute_worker::Runtime::new(final_root.clone(), entry.clone())?;
        Ok(Installed { root: final_root, entry, version: installed })
    }
}
