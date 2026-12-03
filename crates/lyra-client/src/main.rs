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
mod node_approval;
mod workspace_policy;

static CLIENT_DATA: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn data_directory() -> PathBuf {
    CLIENT_DATA.get().expect("client data initialized before serving").clone()
}

#[path = "paired-client/projects.rs"]
mod projects;
#[path = "paired-client/workspace.rs"]
mod workspace;
#[path = "paired-client/http.rs"]
mod http;
#[path = "paired-client/connection.rs"]
mod connection;
#[path = "paired-client/hub.rs"]
mod hub;
#[path = "paired-client/task_queue.rs"]
mod task_queue;
#[path = "paired-client/chat_archive.rs"]
mod chat_archive;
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
#[path = "paired-client/workspace_locks.rs"]
mod workspace_locks;

#[derive(Parser)]
#[command(name = "lyra-client", about = "Local Lyra workspace and MCP client")]
struct Args {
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
    /// Paste the one-time pairing bundle from the compute PC.
    Pair,
    /// Forget the saved compute PC. Revoke its pairing on the PC separately.
    Forget,
    /// Authorize an existing absolute project directory on this device.
    AddProject {
        root: PathBuf,
        #[arg(long)]
        name: Option<String>,
        /// Allow offline native read-only commands with explicit UI approval.
        #[arg(long)]
        native_checks: bool,
    },
    /// Disable a project; retain its identity and history.
    DisableProject { id: String },
    /// List locally registered project identities.
    Projects,
}

fn private_data() -> io::Result<PathBuf> {
    let base = crate::client_data_directory()?;
    let parent = base.parent().ok_or_else(|| io::Error::other("Missing client data parent"))?;
    fs::create_dir_all(parent)?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&base) {
        Ok(()) => {},
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {},
        Err(error) => return Err(error),
    }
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
    base.canonicalize()
}

fn main() -> io::Result<()> {
    let args = Args::parse();
    let data = private_data()?;
    crate::CLIENT_DATA.set(data.clone()).map_err(|_| io::Error::other("Client data already initialized"))?;
    // The credential store's process lock also serializes all local project
    // and pairing commands with the running client.
    let mut store = ClientStore::open(&data)?;
    // Migrate before any pairing mutation or connection supervisor can run.
    let legacy_node=store.load().ok().flatten().map(|saved|format!("pc:{}",saved.peer.fingerprint()));
    projects::Registry::load(&data)?.migrate_compute_grants(&data,legacy_node.as_deref())?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let result = match args.command.unwrap_or(Command::Serve { port: 8787, desktop: false }) {
        Command::Pair => runtime.block_on(pair(&data,&mut store)),
        Command::Forget => {
            if let Some(saved)=store.load().ok().flatten(){projects::Registry::load(&data)?.forget_worker(&data,&format!("pc:{}",saved.peer.fingerprint()))?;}
            store.clear()
        },
        Command::AddProject { root, name, native_checks } => {
            projects::Registry::load(&data)?.add(&data, &root, name, native_checks)
        }
        Command::DisableProject { id } => projects::Registry::load(&data)?.disable(&data, &id),
        Command::Projects => {
            println!("{}", serde_json::to_string_pretty(&projects::Registry::load(&data)?.view())?);
            Ok(())
        }
        Command::Serve { port, desktop } => runtime.block_on(serve(data, store, port, desktop)),
    };
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}

async fn pair(data:&std::path::Path,store: &mut ClientStore) -> io::Result<()> {
    if store.load()?.is_some() { return Err(io::Error::other("Forget the existing peer before pairing again")); }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other("Pairing requires an interactive owner terminal"));
    }
    println!("Paste the one-time pairing bundle from the compute PC:");
    let mut bundle = String::new();
    io::stdin().lock().take(8193).read_line(&mut bundle)?;
    if bundle.len() > 8192 { return Err(io::Error::other("Pairing bundle too large")); }
    let pairing = Pairing::parse(bundle.trim())?;
    let link = client_tls::enroll(pairing, |peer, token| {
        projects::Registry::load(data)?.forget_worker(data,&format!("pc:{}",peer.fingerprint()))?;
        store.save(peer,token)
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
#[cfg(not(target_os = "macos"))]
fn desktop_pipes() -> bool { false }

async fn serve(data: PathBuf, store: ClientStore, port: u16, desktop: bool) -> io::Result<()> {
    if desktop && !desktop_pipes() {
        return Err(io::Error::other("Desktop mode requires macOS and private parent pipes"));
    }
    if port == 0 { return Err(io::Error::other("Use a nonzero loopback port")); }
    lyra_protocol::client_connection::init_connection_log(&data);
    let local_mcp = LocalMcp::open(&data)?;
    let projects = Arc::new(projects::Live::open(data.clone())?);
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    let owner = owner_http::Owner::new(listener.local_addr()?)?;
    let queue = Arc::new(task_queue::Queue::open(&data)?);
    let chat_archive = Arc::new(chat_archive::Archive::open(&data)?);
    let api_catalog = Arc::new(api_catalog::Catalog::open(&data)?);
    let webui_session = Arc::new(webui_session::Session::open(&data)?);
    let (control, supervisor) = connection::Controller::new(store, projects.clone(), queue.clone())?;
    let (stop, stop_rx) = watch::channel(false);
    let mut additional = Vec::new();
    let mut supervisors = tokio::task::JoinSet::new();
    // Each slot has its own credentials and supervisor, but all share
    // the Client's durable workspace admission policy.
    for slot in 1..=7 {
        let (controller, manager) = connection::Controller::new(
            ClientStore::open_slot(&data,slot)?, projects.clone(), queue.clone())?;
        supervisors.spawn(manager.run(stop_rx.clone()));
        additional.push(controller);
    }
    let state = Arc::new(http::StateData {
        owner, local_mcp, projects, control, additional, queue, api_catalog, webui_session, chat_archive,
        pairing_lock: tokio::sync::Mutex::new(()),
        long_calls: Arc::new(tokio::sync::Semaphore::new(2)),
    });
    let parent = if desktop {
        // This is a private inherited pipe, not stdout redirected to a log.
        // Send the owner URL exactly once, after successful initialization.
        // The parent keeps stdin open; EOF also handles a crashed GUI.
        use std::io::Write;
        let (gone, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
            let _ = gone.send(());
        });
        let mut output = io::stdout().lock();
        writeln!(output, "LYRA_DESKTOP_READY {}", state.owner.private_url())?;
        output.flush()?;
        Some(rx)
    } else {
        state.owner.print_url("Lyra Client");
        println!("Local MCP: http://{}/mcp", state.owner.host());
        None
    };
    let queue_runner = http::run_queue(state.clone());
    let server = async { axum::serve(listener, http::routes(state).into_make_service()).await };
    let manager = supervisor.run(stop_rx);
    tokio::pin!(manager);
    let mut primary_done = false;
    let result = tokio::select! {
        result = &mut manager => { primary_done = true; result },
        result = supervisors.join_next(), if !supervisors.is_empty() => {
            match result {
                Some(Ok(Err(error))) => Err(error),
                Some(Err(error)) => Err(io::Error::other(error)),
                _ => Err(io::Error::other("Additional compute supervisor stopped")),
            }
        },
        result = queue_runner => result,
        result = server => result,
        result = tokio::signal::ctrl_c() => result,
        _ = async {
            match parent {
                Some(rx) => { let _ = rx.await; }
                None => std::future::pending::<()>().await,
            }
        } => Ok(()),
    };
    stop.send_replace(true);
    let primary_result = if primary_done { Ok(()) } else { manager.await };
    while let Some(joined) = supervisors.join_next().await {
        if let Ok(Err(error)) = joined { eprintln!("Additional compute shutdown: {:?}",error.kind()); }
    }
    primary_result?;
    result
}
