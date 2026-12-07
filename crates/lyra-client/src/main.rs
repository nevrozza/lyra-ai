//! Standalone workspace-side Lyra process. It starts no model engine or
//! protected compute worker. The only listener is the owner's loopback MCP/UI.
use std::{fs, io::{self, BufRead, IsTerminal, Read}, path::PathBuf, sync::Arc, time::Duration};

use clap::{Parser, Subcommand};
use lyra_protocol::{
    client_store::{ClientStore, LocalMcp},
    client_tls::{self, Pairing},
};
use tokio::{net::TcpListener, sync::watch};

use lyra_workspace::{remote_fs, sandbox, storage, data_paths::{agent_data_directory, client_data_directory}};
use lyra_protocol::{owner_http, workspace_manifest as remote_workspaces};

mod node;
mod node_access;
mod launcher;
mod node_approval;
mod terminal_session;
mod terminal_archive;
mod workspace_policy;
mod agent_settings;
mod connection_hints;
mod mcp_transport;
mod mcp_runtime;
mod client_runtime;
#[cfg(any(unix,windows))]
mod runtime_install;

static CLIENT_DATA: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn data_directory() -> PathBuf {
    CLIENT_DATA.get().expect("client data initialized before serving").clone()
}

#[path = "paired-client/projects.rs"]
mod projects;
#[path = "paired-client/workspace.rs"]
mod workspace;
#[path = "paired-client/mirror.rs"]
mod mirror;
#[path = "paired-client/http.rs"]
mod http;
#[path = "paired-client/connection.rs"]
mod connection;
#[path = "paired-client/hub.rs"]
mod hub;
#[path = "paired-client/task_queue.rs"]
mod task_queue;
#[path = "paired-client/executor.rs"]
mod executor;
#[path = "paired-client/api_catalog.rs"]
mod api_catalog;
#[path = "paired-client/webui_session.rs"]
mod webui_session;
#[path = "paired-client/api_stream.rs"]
mod api_stream;
#[path = "paired-client/api_tools.rs"]
mod api_tools;
#[path = "paired-client/api_workspace.rs"]
mod api_workspace;
#[path = "paired-client/api_chat.rs"]
mod api_chat;
#[path = "paired-client/text_chats.rs"]
mod text_chats;
#[path = "paired-client/compute_text.rs"]
mod compute_text;
#[path = "paired-client/generation_jobs.rs"]
mod generation_jobs;
#[path = "paired-client/pi_broker.rs"]
mod pi_broker;
#[path = "paired-client/pi_runner.rs"]
mod pi_runner;
#[path = "paired-client/workspace_locks.rs"]
mod workspace_locks;

#[derive(Parser)]
#[command(name = "lyra-client", about = "Local Lyra workspace and MCP client")]
struct Args {
    /// Internal AppContainer launch plan. Never a remote or UI command.
    #[arg(long, hide = true)]
    internal_compute_worker: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run local MCP, UI and the persistent outbound connection.
    Serve {
        #[arg(long, default_value_t = 8787)]
        port: u16,
        /// Internal desktop parent pipe protocol. Not a public network API.
        #[arg(long, hide = true)]
        desktop: bool,
    },
    /// Paste the one-time pairing bundle into a specified Compute slot.
    Pair { #[arg(long, value_parser = clap::value_parser!(u8).range(0..=7))] slot:u8 },
    /// Forget an explicitly selected Compute slot. Revoke its pairing on the PC separately.
    Forget { #[arg(long, value_parser = clap::value_parser!(u8).range(0..=7))] slot:u8 },
    /// Authorize an existing absolute project directory on this device.
    AddProject {
        root: PathBuf,
        #[arg(long)]
        name: Option<String>,
        /// Allow offline native read-only commands with explicit UI approval.
        #[arg(long)]
        native_checks: bool,
    },
    /// Archive a settled project; retain its identity, settings and history.
    ArchiveProject { id: String },
    /// List locally registered project identities.
    Projects,
    /// Select a previously provisioned trusted Pi generation in the reserved runtime directory.
    SelectPiRuntime { generation: String, entry: PathBuf },
    /// Install official Pi and a shared managed Node LTS release.
    #[cfg(any(unix,windows))]
    InstallPiRuntime {
        /// latest or an exact stable release.
        #[arg(long, default_value = "latest")]
        version: String,
    },
    /// Inspect the local Pi selection; does not launch or download anything.
    PiRuntimeStatus,
}

// A copied or restored portable installation may have acquired broader
// directory permissions. Tighten only our own real directory, through its
// open descriptor; never follow a symlink or change ownership.
#[cfg(target_os = "macos")]
fn repair_private_data(path: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let directory = fs::OpenOptions::new().read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)?;
    let meta = directory.metadata()?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other("Client data directory must belong to the current user"));
    }
    if meta.mode() & 0o777 != 0o700 {
        directory.set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod private_data_tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    #[test]
    fn restores_owner_only_directory_permissions_without_changing_contents() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        fs::create_dir(&data).unwrap();
        fs::write(data.join("keep"), b"keep").unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
        repair_private_data(&data).unwrap();
        assert_eq!(fs::metadata(&data).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::read(data.join("keep")).unwrap(), b"keep");
        let alias = temp.path().join("alias");
        symlink(&data, &alias).unwrap();
        assert!(repair_private_data(&alias).is_err());
    }

    #[test]
    fn restores_moved_data_subdirectories_without_touching_files_or_links() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().canonicalize().unwrap();
        for name in ["agents", "connections", "auth", "projects", "pi", "logs"] {
            let path = data.join(name);
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            let file = path.join("keep");
            fs::write(&file, b"keep").unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(private_child(&data, name).unwrap(), path);
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o700);
            assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o644);
            assert_eq!(fs::read(&file).unwrap(), b"keep");
        }
        let other = tempfile::tempdir().unwrap();
        fs::set_permissions(other.path(), fs::Permissions::from_mode(0o755)).unwrap();
        symlink(other.path(), data.join("redirect")).unwrap();
        assert!(private_child(&data, "redirect").is_err());
        assert_eq!(fs::metadata(other.path()).unwrap().mode() & 0o777, 0o755);
    }
}

// Fixed owner-controlled subdirectories; never accept a symlink or junction.
fn private_child(base: &std::path::Path, name: &str) -> io::Result<PathBuf> {
    let path = base.join(name);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&path) {
        Ok(()) => {},
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {},
        Err(error) => return Err(error),
    }
    #[cfg(target_os = "macos")]
    repair_private_data(&path).map_err(|error| io::Error::other(format!("Client data subdirectory {}: {error}", path.display())))?;
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(io::Error::other("Unsafe Client data subdirectory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            return Err(io::Error::other("Client data subdirectory must be owner-private"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("Client data subdirectory is a reparse point"));
        }
    }
    let resolved = path.canonicalize()?;
    if resolved.parent() != Some(base.canonicalize()?.as_path()) {
        return Err(io::Error::other("Client data subdirectory redirected"));
    }
    Ok(resolved)
}

fn private_data() -> io::Result<PathBuf> {
    let base = crate::client_data_directory()?;
    let parent = base.parent().ok_or_else(|| io::Error::other("Missing client data parent"))?;
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        match fs::DirBuilder::new().mode(0o700).create(parent) {
            Ok(()) => {},
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {},
            Err(error) => return Err(error),
        }
        let meta=fs::symlink_metadata(parent)?;
        if !meta.is_dir() || meta.uid()!=unsafe{libc::geteuid()} || meta.mode()&0o077!=0 {
            return Err(io::Error::other("Lyra portable folder must be a real owner-private directory"));
        }
    }
    #[cfg(not(target_os = "macos"))]
    fs::create_dir_all(parent)?;
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    match builder.create(&base) {
        Ok(()) => {},
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {},
        Err(error) => return Err(error),
    }
    #[cfg(target_os = "macos")]
    repair_private_data(&base).map_err(|error| io::Error::other(format!("Client data directory {}: {error}", base.display())))?;
    let meta = fs::symlink_metadata(&base)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(io::Error::other("Unsafe client data directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            return Err(io::Error::other("Client data directory must be private to the owner"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 { return Err(io::Error::other("Client data directory is a reparse point")); }
    }
    let base = base.canonicalize()?;
    for name in ["agents", "connections", "auth", "projects", "pi", "logs"] {
        private_child(&base, name)?;
    }
    Ok(base)
}

/// Keep abandoned Mac run stages inside the portable installation. The
/// Windows helper still validates its existing OS temporary-directory contract.
fn pi_stage() -> io::Result<tempfile::TempDir> {
    let mut builder=tempfile::Builder::new();
    builder.prefix("lyra-pi-project-");
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        let root=lyra_workspace::data_paths::macos_client_root()?;
        let cache=root.join("cache");
        match fs::DirBuilder::new().mode(0o700).create(&cache){
            Ok(())=>{},
            Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>{},
            Err(e)=>return Err(e),
        }
        let meta=fs::symlink_metadata(&cache)?;
        if !meta.is_dir() || meta.uid()!=unsafe{libc::geteuid()} || meta.mode()&0o077!=0{
            return Err(io::Error::other("Unsafe Client cache directory"));
        }
        builder.tempdir_in(cache)
    }
    #[cfg(not(target_os = "macos"))]
    builder.tempdir()
}

fn startup_error(stage: &str, error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{stage}: {error}"))
}

fn main() -> io::Result<()> {
    let args = Args::parse();
    if let Some(plan)=args.internal_compute_worker {
        std::process::exit(lyra_workspace::pi_runtime::run_windows_helper(&plan)?);
    }
    let data = private_data().map_err(|e|startup_error("Client data directory",e))?;
    crate::CLIENT_DATA.set(data.clone()).map_err(|_| io::Error::other("Client data already initialized"))?;
    // The credential store's process lock also serializes all local project
    // and pairing commands with the running client.
    let mut stores=(0..=7).map(|slot|ClientStore::open_slot(&data.join("connections"),slot).map_err(|e|startup_error(&format!("Pairing store slot {slot} (check for another running Client)"),e))).collect::<io::Result<Vec<_>>>()?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let result = match args.command.unwrap_or(Command::Serve { port: 8787, desktop: false }) {
        Command::Pair {slot} => runtime.block_on(pair(&data,&mut stores,slot)),
        Command::Forget {slot} => {
            let store=&mut stores[usize::from(slot)];
            if let Some(saved)=store.load().ok().flatten(){projects::Registry::load(&data)?.forget_worker(&data,&format!("pc:{}",saved.peer.fingerprint()))?;}
            store.clear()
        },
        Command::AddProject { root, name, native_checks } => {
            projects::Registry::load(&data)?.add(&data, &root, name, native_checks)
        }
        Command::ArchiveProject { id } => {
            task_queue::Queue::open(&data.join("projects"))?.ensure_archive_idle(&id)?;
            text_chats::Chats::open(&data.join("projects"))?.ensure_archive_idle(&id)?;
            projects::Registry::load(&data)?.archive(&data, &id)
        },
        Command::Projects => {
            println!("{}", serde_json::to_string_pretty(&projects::Registry::load(&data)?.view())?);
            Ok(())
        }
        Command::SelectPiRuntime {generation,entry} => client_runtime::select(&data,generation,entry),
        #[cfg(any(unix,windows))]
        Command::InstallPiRuntime {version} => runtime.block_on(runtime_install::install(&data,&version)),
        Command::PiRuntimeStatus => {
            println!("{}",serde_json::to_string_pretty(&client_runtime::status(&data)?)?);
            Ok(())
        }
        Command::Serve { port, desktop } => runtime.block_on(serve(data, stores, port, desktop)),
    };
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}

async fn pair(data:&std::path::Path,stores:&mut [ClientStore],slot:u8) -> io::Result<()> {
    let index=usize::from(slot);
    if stores[index].load()?.is_some() { return Err(io::Error::other("Forget the existing peer before pairing again")); }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other("Pairing requires an interactive owner terminal"));
    }
    println!("Paste the one-time pairing bundle from the compute PC:");
    let mut bundle = String::new();
    io::stdin().lock().take(8193).read_line(&mut bundle)?;
    if bundle.len() > 8192 { return Err(io::Error::other("Pairing bundle too large")); }
    let pairing = Pairing::parse(bundle.trim())?;
    let link = client_tls::enroll(pairing, |peer, token| {
        for (i,store) in stores.iter().enumerate(){
            if i!=index&&store.load()?.is_some_and(|saved|saved.peer.fingerprint()==peer.fingerprint()){
                return Err(io::Error::other("This Compute identity is already paired in another slot"));
            }
        }
        projects::Registry::load(data)?.forget_worker(data,&format!("pc:{}",peer.fingerprint()))?;
        stores[index].save(peer,token)
    }).await?;
    // Enrollment is persisted on both sides. A later serve starts a fresh
    // epoch with the owner's current project manifest.
    drop(link);
    println!("Paired. Run lyra-client serve to connect.");
    Ok(())
}

#[cfg(target_os = "macos")]
fn desktop_pipes() -> bool {
    [libc::STDIN_FILENO, libc::STDOUT_FILENO].into_iter().all(|fd| {
        // SAFETY: fstat initializes the provided stat on success.
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        unsafe { libc::fstat(fd, stat.as_mut_ptr()) == 0
            && stat.assume_init().st_mode & libc::S_IFMT == libc::S_IFIFO }
    })
}
#[cfg(windows)]
fn desktop_pipes() -> bool {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(kind: u32) -> *mut c_void;
        fn GetFileType(handle: *mut c_void) -> u32;
    }
    const FILE_TYPE_PIPE: u32 = 3;
    [(-10i32) as u32, (-11i32) as u32].into_iter().all(|kind| unsafe {
        GetFileType(GetStdHandle(kind)) == FILE_TYPE_PIPE
    })
}
#[cfg(not(any(target_os = "macos", windows)))]
fn desktop_pipes() -> bool { false }

async fn serve(data: PathBuf, stores: Vec<ClientStore>, port: u16, desktop: bool) -> io::Result<()> {
    if desktop && !desktop_pipes() {
        return Err(io::Error::other("Desktop mode requires macOS or Windows and private parent pipes"));
    }
    if port == 0 { return Err(io::Error::other("Use a nonzero loopback port")); }
    lyra_protocol::client_connection::init_connection_log(&data.join("logs"));
    let local_mcp = LocalMcp::open(&data.join("auth")).map_err(|e|startup_error("Local MCP credential",e))?;
    let agent_settings = agent_settings::initialize(&data).map_err(|e|startup_error("Agent settings",e))?;
    let projects = Arc::new(projects::Live::open(data.clone()).map_err(|e|startup_error("Project store",e))?);
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await.map_err(|e|startup_error(&format!("Bind 127.0.0.1:{port} (check whether Client is already running)"),e))?;
    let browser_auth = lyra_protocol::client_store::BrowserAuth::open(&data.join("auth")).map_err(|e|startup_error("Browser credential store",e))?;
    let owner = owner_http::Owner::with_browser_auth(listener.local_addr()?, browser_auth)?;
    let queue = Arc::new(task_queue::Queue::open(&data.join("projects")).map_err(|e|startup_error("Task queue",e))?);
    let text_chats = Arc::new(text_chats::Chats::open_with_media(&data.join("projects"),&data).map_err(|e|startup_error("Chat store",e))?);
    let generation_jobs=Arc::new(generation_jobs::Store::open(&data).map_err(|e|startup_error("Generation receipts",e))?);
    // The slot credential locks exclude other Client processes. No workers
    // or HTTP handlers are running yet, so marking cannot race admission.
    match http::cleanup_media(&data,&queue,&text_chats){
        Ok(report) if report.removed>0=>eprintln!("Cleaned {} unused image assets ({} bytes)",report.removed,report.bytes),
        Ok(_)=>{},
        Err(error)=>eprintln!("Image cleanup skipped or incomplete: {error}"),
    }
    let api_catalog = Arc::new(api_catalog::Catalog::open(&data.join("connections")).map_err(|e|startup_error("API catalog",e))?);
    let webui_session = Arc::new(webui_session::Session::open(&data.join("connections")).map_err(|e|startup_error("WebUI session store",e))?);
    let (stop, stop_rx) = watch::channel(false);
    let mut controllers=Vec::with_capacity(stores.len());
    let mut supervisors=tokio::task::JoinSet::new();
    for store in stores{
        let (controller,manager)=connection::Controller::new(store,projects.clone(),queue.clone(),text_chats.clone())?;
        supervisors.spawn(manager.run(stop_rx.clone()));
        controllers.push(controller);
    }
    let state = Arc::new(http::StateData {
        owner, local_mcp, projects, controllers, queue, api_catalog, webui_session, text_chats, agent_settings,
        pairing_lock: tokio::sync::Mutex::new(()),
        generation_jobs:generation_jobs.clone(),
        launcher: launcher::Mailbox::new(desktop),
    });
    // Enabled servers were explicitly authorized in Client settings. Probe
    // without holding up desktop startup or blocking the async reactor.
    let startup_mcp=state.agent_settings.clone();
    let mcp_stop=stop_rx.clone();
    let startup_mcp_task=tokio::task::spawn_blocking(move||startup_mcp.mcp_runtime.probe_all(startup_mcp.mcp_store(),&||*mcp_stop.borrow()));
    let parent = if desktop {
        // Only the private parent pipe can issue a browser launch ticket.
        // EOF asks the supervisor to drain, even if the tray crashes.
        use std::io::Write;
        let (gone, rx) = tokio::sync::oneshot::channel();
        {
            let mut output=io::stdout().lock();
            writeln!(output,"LYRA_DESKTOP_READY")?;
            output.flush()?;
        }
        let desktop_state=state.clone();
        std::thread::spawn(move || {
            let mut input=io::stdin().lock();
            let mut request=[0u8;5];
            while input.read_exact(&mut request).is_ok() {
                let frame=match &request {
                    b"STOP\n"=>break,
                    b"MENU\n"=>desktop_state.launcher.take(),
                    b"PICK_FILES\n"=>{
                        let mut result=String::new();
                        if (&mut input).take(524290).read_line(&mut result).is_err()||!result.ends_with('\n'){break}
                        result.pop();
                        if desktop_state.launcher.files_result(&result).is_err(){break}
                        continue;
                    },
                    b"PICK\n"=>{
                        let mut result=String::new();
                        if (&mut input).take(65538).read_line(&mut result).is_err()||!result.ends_with('\n'){break}
                        result.pop();
                        if desktop_state.launcher.folder_result(&result).is_err(){break}
                        continue;
                    },
                    b"CODE\n"=>match desktop_state.owner.browser_code(){
                        Ok(code)=>format!("LYRA_BROWSER {code}"),
                        Err(_)=>"LYRA_BROWSER_ERROR".to_owned(),
                    },
                    b"DROP\n"=>if desktop_state.owner.reset_browser_access().is_ok(){
                        "LYRA_BROWSER_RESET".to_owned()
                    }else{"LYRA_BROWSER_ERROR".to_owned()},
                    _=>break,
                };
                let mut output=io::stdout().lock();
                if writeln!(output,"{frame}").and_then(|_|output.flush()).is_err(){break}
            }
            let _=gone.send(());
        });
        Some(rx)
    } else {
        state.owner.print_url("Lyra Client");
        println!("Local MCP: http://{}/mcp", state.owner.host());
        None
    };
    let queue_runner = http::run_queue(state.clone());
    let pipeline_runner = http::run_generation_pipelines(state.clone());
    let server = async { axum::serve(listener, http::routes(state).into_make_service()).await };
    let result = tokio::select! {
        result = supervisors.join_next(), if !supervisors.is_empty() => {
            match result {
                Some(Ok(Err(error))) => Err(error),
                Some(Err(error)) => Err(io::Error::other(error)),
                _ => Err(io::Error::other("Compute supervisor stopped")),
            }
        },
        result = queue_runner => result,
        result = pipeline_runner => result,
        result = server => result,
        result = tokio::signal::ctrl_c() => result,
        _ = async {
            match parent {
                Some(rx) => { let _ = rx.await; }
                None => std::future::pending::<()>().await,
            }
        } => Ok(()),
    };
    generation_jobs.shutdown();
    stop.send_replace(true);
    let _=startup_mcp_task.await;
    let mut result=result;
    while let Some(joined) = supervisors.join_next().await {
        match joined {
            Ok(Ok(()))=>{},
            Ok(Err(error))=>{eprintln!("Compute shutdown: {:?}",error.kind());if result.is_ok(){result=Err(error);}},
            Err(error)=>{if result.is_ok(){result=Err(io::Error::other(error));}},
        }
    }
    generation_jobs.drain().await;
    result
}
