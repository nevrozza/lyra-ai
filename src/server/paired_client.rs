//! Standalone workspace-side Lyra process. It starts no model engine or
//! protected compute worker. The only listener is the owner's loopback MCP/UI.
use std::{collections::BTreeMap, fs, io::{self, BufRead, IsTerminal, Read}, path::PathBuf, sync::Arc, time::Duration};

use clap::{Parser, Subcommand};
use lyra_agent::{
    client_connection::{self, ClientStatus},
    client_link::Handle,
    client_pairing::Token,
    client_store::{ClientStore, LocalMcp},
    client_tls::{self, Pairing},
};
use tokio::{net::TcpListener, sync::watch};

use super::{node, node_access, node_approval, remote_fs, remote_workspaces, devices};
#[path = "paired-client/projects.rs"]
mod projects;
#[path = "paired-client/workspace.rs"]
mod workspace;
#[path = "paired-client/http.rs"]
mod http;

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
    use std::env;
    let base = if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(PathBuf::from).map(|p| p.join("LyraClient"))
    } else if cfg!(target_os = "macos") {
        env::var_os("HOME").map(PathBuf::from).map(|p| p.join("Library/Application Support/LyraClient"))
    } else {
        env::var_os("XDG_DATA_HOME").map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
            .map(|p| p.join("lyra-client"))
    }.ok_or_else(|| io::Error::other("Missing owner application data directory"))?;
    if !base.is_absolute() { return Err(io::Error::other("Client data directory must be absolute")); }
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

pub(super) fn main() -> io::Result<()> {
    let args = Args::parse();
    let data = private_data()?;
    crate::CLIENT_DATA.set(data.clone()).map_err(|_| io::Error::other("Client data already initialized"))?;
    // The credential store's process lock also serializes all local project
    // and pairing commands with the running client.
    let mut store = ClientStore::open(&data)?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let result = match args.command.unwrap_or(Command::Serve { port: 8787 }) {
        Command::Pair => runtime.block_on(pair(&mut store)),
        Command::Forget => store.clear(),
        Command::AddProject { root, name, native_checks } => {
            projects::Registry::load(&data)?.add(&data, &root, name, native_checks)
        }
        Command::DisableProject { id } => projects::Registry::load(&data)?.disable(&data, &id),
        Command::Projects => {
            println!("{}", serde_json::to_string_pretty(&projects::Registry::load(&data)?.view())?);
            Ok(())
        }
        Command::Serve { port } => runtime.block_on(serve(data, store, port)),
    };
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}

async fn pair(store: &mut ClientStore) -> io::Result<()> {
    if store.load()?.is_some() { return Err(io::Error::other("Forget the existing peer before pairing again")); }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other("Pairing requires an interactive owner terminal"));
    }
    println!("Paste the one-time pairing bundle from the compute PC:");
    let mut bundle = String::new();
    io::stdin().lock().take(8193).read_line(&mut bundle)?;
    if bundle.len() > 8192 { return Err(io::Error::other("Pairing bundle too large")); }
    let pairing = Pairing::parse(bundle.trim())?;
    let link = client_tls::enroll(pairing, |peer, token| store.save(peer, token)).await?;
    // Enrollment is persisted on both sides. A later serve starts a fresh
    // epoch with the owner's current project manifest.
    drop(link);
    println!("Paired. Run lyra-client serve to connect.");
    Ok(())
}

async fn serve(data: PathBuf, store: ClientStore, port: u16) -> io::Result<()> {
    if port == 0 { return Err(io::Error::other("Use a nonzero loopback port")); }
    let projects = Arc::new(projects::Live::open(data)?);
    let credentials = store.load()?;
    let local_mcp = LocalMcp::open(&data)?;
    let ui_token = Token::generate()?;
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    let host = format!("127.0.0.1:{port}");
    let (stop, stop_rx) = watch::channel(false);
    let (status, status_rx) = watch::channel(ClientStatus::Stopped);
    let (ready, ready_rx) = watch::channel::<Option<Handle>>(None);
    let (synced, synced_rx) = watch::channel(BTreeMap::new());
    let state = Arc::new(http::StateData {
        host: host.clone(), ui_token, local_mcp, status: status_rx, ready: ready_rx,
        projects: projects.clone(), synced: synced_rx, paired: credentials.is_some(), error: std::sync::Mutex::new(None),
    });
    let _store = store; // Keep exclusive owner store lock until service shutdown.
    if io::stdout().is_terminal() {
        // Fragment is not transmitted to the HTTP server. The page removes
        // it from the address bar; only this owner receives the UI secret.
        println!("Lyra Client: http://{host}/#{}", state.ui_token.expose());
    } else {
        println!("Lyra Client: http://{host}/ (owner UI requires an interactive launch)");
    }
    println!("Local MCP: http://{host}/mcp");
    let supervisor = credentials.map(|credentials| {
        let state = state.clone();
        tokio::spawn(async move {
            let result = client_connection::run_client(&credentials, None, stop_rx, status, move |link| {
                workspace::serve(link, projects.subscribe(), ready.clone(), synced.clone())
            }).await;
            if let Err(error) = &result {
                *state.error.lock().expect("client error") = Some(error.to_string());
            }
            result
        })
    });
    let server = axum::serve(listener, http::routes(state).into_make_service());
    let result = tokio::select! {
        result = server => result,
        result = tokio::signal::ctrl_c() => result,
    };
    stop.send_replace(true);
    if let Some(supervisor) = supervisor {
        supervisor.await.map_err(io::Error::other)??;
    }
    result
}
