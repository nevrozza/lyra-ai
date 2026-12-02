//! Experimental paired compute host. Only authenticated TLS RPC reaches the
//! protected Compute-only dispatcher. Pairing has its own loopback owner UI.
use std::{io::{self, BufRead, IsTerminal}, path::{Path, PathBuf}, sync::Arc, time::Duration};

use lyra_protocol::{
    client_connection::{self, HostStatus},
    client_link::{Outcome, Request},
    client_store::HostStore,
    client_tls::{Host, HostLink},
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::{Mutex, mpsc, watch}, task::JoinSet};

use crate::{Options, run::Snapshot};
use super::{App, EngineServices, compute_worker, mcp, node, projects, remote_workspaces};

fn runtime(options: &Options) -> io::Result<compute_worker::Runtime> {
    compute_worker::Runtime::new(
        options.paired_runtime.clone().ok_or_else(|| io::Error::other("Missing protected Pi runtime"))?,
        options.paired_entry.clone().ok_or_else(|| io::Error::other("Missing protected Pi entrypoint"))?,
    )
}

/// Resolve only local owner-controlled runtime inputs under the common server
/// lock. The network listener is not opened until preparation succeeds.
async fn prepare_runtime(options: &mut Options) -> io::Result<()> {
    match (&options.paired_runtime, &options.paired_entry) {
        (Some(_), Some(_)) => {
            runtime(options)?;
            return Ok(());
        }
        (None, None) => {},
        _ => return Err(io::Error::other("Supply both protected runtime and relative Pi entry")),
    }
    let selected = match super::managed_runtime::selected()? {
        Some(selected) => selected,
        None if options.paired_install_runtime && super::managed_runtime::supported() => {
            println!("Preparing the official Pi runtime using the existing protected installer...");
            super::managed_runtime::install("latest".to_owned()).await?
        }
        None if super::managed_runtime::supported() => {
            return Err(io::Error::other("No managed Pi runtime. Start with --paired-install-runtime to authorize initial installation, or supply explicit runtime paths."));
        }
        None => return Err(io::Error::other("Managed Pi preparation is Windows-only; supply --paired-runtime and --paired-entry on this platform.")),
    };
    println!("Using managed protected Pi {}", selected.version);
    options.paired_runtime = Some(selected.root);
    options.paired_entry = Some(selected.entry);
    runtime(options)?;
    Ok(())
}

pub(super) async fn serve(mut options: Options, data: PathBuf, supervisor: Option<Arc<super::launcher_control::Supervisor>>) -> io::Result<()> {
    // The common server lock is held by our caller throughout this mode.
    let address = options.paired_listen.ok_or_else(|| io::Error::other("Missing paired address"))?;
    if !lyra_protocol::client_pairing::allowed_endpoint(address.into()) {
        return Err(io::Error::other("Use an explicit private IPv4 or loopback address and nonzero port"));
    }
    prepare_runtime(&mut options).await?;
    let engines = Arc::new(EngineServices::new(&data));
    let _shutdown = HostShutdown(engines.clone());
    if options.paired_start_rustingstrata {
        let engines = engines.clone();
        tokio::task::spawn_blocking(move || engines.strata.start_configured())
            .await.map_err(io::Error::other)??;
    }
    let (store, host) = HostStore::open(&data)?;
    let store = Arc::new(store);
    let host = Arc::new(host);
    let listener = TcpListener::bind(address).await?;
    let endpoint = listener.local_addr()?;
    let (stop, stop_rx) = watch::channel(false);
    let (status, mut status_rx) = watch::channel(HostStatus::Listening);
    let ui_port = options.paired_ui_port.unwrap_or(8790);
    if ui_port == 0 { return Err(io::Error::other("Use a nonzero owner UI port")); }
    let ui_listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, ui_port)).await?;
    let owner = lyra_protocol::owner_http::Owner::new(ui_listener.local_addr()?)?;
    owner.print_url("Lyra Compute");
    let dashboard = Arc::new(super::paired_dashboard::Dashboard::new(data.clone(), owner.host().to_owned()));
    dashboard.install_local(&options, &engines).await?;
    if let Some(supervisor) = &supervisor {
        // The owner fragment is only transferred through the private
        // per-child launcher directory, never a log or remote RPC.
        supervisor.ready("compute", ui_port, Some(&owner.private_url()))?;
    }
    let setup = Arc::new(super::paired_host_ui::Setup {
        owner, endpoint, host: host.clone(), store: store.clone(), status: status_rx.clone(), dashboard: dashboard.clone(), supervisor: supervisor.clone(),
        network: super::network_dashboard::NetworkDashboard::new(endpoint, dashboard.clone()),
    });
    let ui = async { axum::serve(ui_listener, super::paired_host_ui::routes(setup).into_make_service_with_connect_info::<std::net::SocketAddr>()).await };
    tokio::pin!(ui);
    let options = Arc::new(options);
    let (commands, mut command_rx) = mpsc::channel::<String>(4);
    // Pairing secrets are shown only on an explicit local terminal action.
    // Never print them to redirected logs, launch arguments or network replies.
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    if interactive {
        std::thread::spawn(move || {
            for line in io::stdin().lock().lines() {
                let Ok(line) = line else { break; };
                if commands.blocking_send(line.trim().to_owned()).is_err() { break; }
            }
        });
        println!("Paired compute on {endpoint}. Local commands: pair, revoke, status, quit.");
    } else {
        println!("Paired compute on {endpoint}. Pair/revoke requires an interactive local terminal.");
    }

    let service = client_connection::run_host(listener, host.clone(), store.clone(), stop_rx, status, {
        let options = options.clone();
        let data = data.clone();
        let host = host.clone();
        let engines = engines.clone();
        let dashboard = dashboard.clone();
        move |link| {
            let options = options.clone();
            let data = data.clone();
            let host = host.clone();
            let engines = engines.clone();
            let dashboard = dashboard.clone();
            async move { serve_epoch(link, &options, &data, host, &engines, &dashboard).await }
        }
    });
    tokio::pin!(service);
    let interrupt = tokio::signal::ctrl_c();
    tokio::pin!(interrupt);
    loop {
        tokio::select! {
            result = &mut service => return result,
            result = &mut ui => {
                stop.send_replace(true);
                service.await?;
                return result;
            }
            result = super::launcher_control::Supervisor::wait(supervisor.as_deref()) => {
                stop.send_replace(true);
                result?;
                return service.await;
            }
            result = &mut interrupt => {
                stop.send_replace(true);
                result?;
                return service.await;
            }
            command = command_rx.recv(), if interactive => {
                match command.as_deref() {
                    Some("pair") => match host.offer(endpoint) {
                        Ok(bundle) => println!("{bundle}"),
                        Err(_) => eprintln!("Cannot generate pairing offer; revoke the existing device or resolve credential storage first."),
                    },
                    Some("revoke") => {
                        if let Err(error) = host.revoke(|| store.clear()) {
                            eprintln!("Credential revocation could not be persisted: {error}. Access is blocked in this process; repair storage before restart.");
                        } else { println!("Pairing revoked."); }
                    }
                    Some("status") => println!("{:?}", *status_rx.borrow_and_update()),
                    Some("quit") => { stop.send_replace(true); return service.await; }
                    Some(_) => println!("Commands: pair, revoke, status, quit."),
                    None => { stop.send_replace(true); return service.await; }
                }
            }
        }
    }
}

async fn serve_epoch(mut link: HostLink, options: &Options, data: &Path, host: Arc<Host>, engines: &EngineServices, dashboard: &super::paired_dashboard::Dashboard) -> io::Result<()> {
    let handle = link.handle();
    let incoming = match tokio::time::timeout(Duration::from_secs(30), link.recv()).await {
        Ok(Some(incoming)) => incoming,
        _ => return Ok(()),
    };
    let (request, reply) = incoming.into_parts();
    let Request::Projects { projects: offered } = request else {
        let _ = reply.send(Outcome::Error("Send the approved project manifest before MCP".into()));
        return Ok(());
    };
    let active = offered;
    if lyra_protocol::workspace_manifest::validate(&active).is_err() {
        let _ = reply.send(Outcome::Error("Invalid client project manifest".into()));
        return Ok(());
    }
    let device = link.device_id().to_owned();
    // Device ID is derived on the host from the authenticated credential.
    // Never use a peer-supplied path or name as a catalog directory.
    if device.len() != 64 || !device.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(io::Error::other("Invalid authenticated device identity"));
    }
    let directory = data.join("paired-projects").join(&device);
    std::fs::create_dir_all(&directory)?;
    let store = projects::Store::new(directory.clone());
    let roots = match remote_workspaces::reconcile_paired(&directory, &store, &device, &active) {
        Ok(roots) => roots,
        Err(error) => {
            eprintln!("Paired project catalog unavailable: {error}");
            let _ = reply.send(Outcome::Error("Project catalog unavailable; verify client bindings locally".into()));
            return Ok(());
        }
    };
    // A single execution/catalog App owns all mutable provider state at a
    // time. An authenticated peer must not interrupt active local work.
    if !dashboard.begin_remote().await? {
        // A manifest error is permanent on the client. A busy/paused
        // host instead closes the transport, allowing normal backoff.
        drop(reply);
        handle.close();
        return Ok(());
    }
    let compute = node::Compute {
        alias: "paired-client".into(), roots: std::sync::RwLock::new(roots),
        link: handle.clone(), slot: Mutex::default(), pi_runtime: runtime(options)?,
    };
    let app = super::build_app(options, data.to_path_buf(), "paired-client".into(), None,
        Some(compute), store, None, directory.join("delegation-quality.json"), engines)?;
    let _shutdown = EpochShutdown(&app);
    if let Err((_, error)) = app.projects.recover_tasks() {
        return Err(io::Error::other(format!("Paired queue recovery failed: {error}")));
    }
    dashboard.install_remote(app.clone()).await?;
    let mut background = JoinSet::new();
    background.spawn(projects::queue::dispatch(app.clone()));
    background.spawn(super::discover_startup_models(app.clone(), options.model.clone()));
    background.spawn(super::models::clean_context_profiles(app.clone()));
    background.spawn(super::runtime_profiles::sample_active(app.clone()));
    let mut calls = JoinSet::new();
    // The manifest reply is the application readiness checkpoint, not merely
    // the TLS handshake. Queued work has the exact epoch's approved roots.
    if reply.send(Outcome::Ok(project_mapping(&app))).is_ok() {
        background.spawn(super::paired_metrics::publish(app.clone(), handle.clone(), host.clone(), device.clone()));
        loop {
            tokio::select! {
                biased;
                result = calls.join_next(), if !calls.is_empty() => {
                    if result.is_some_and(|result| result.is_err()) { handle.close(); break; }
                }
                incoming = link.recv() => {
                    let Some(incoming) = incoming else { break; };
                    let (request, reply) = incoming.into_parts();
                    match request {
                        Request::Mcp { message } => {
                            let app = app.clone();
                            calls.spawn(async move {
                                let result = mcp::dispatch(app, message).await.unwrap_or(Value::Null);
                                let _ = reply.send(Outcome::Ok(result));
                            });
                        }
                        Request::EngineControl { engine, action } => {
                            let app = app.clone();
                            let host = host.clone();
                            let device = device.clone();
                            let handle = handle.clone();
                            calls.spawn(async move {
                                let result = super::paired_engines::execute(app, host, device, handle, engine, action).await;
                                let _ = reply.send(result);
                            });
                        }
                        Request::Projects { projects: offered } => {
                            let active = offered;
                            let compute = app.compute.as_ref().expect("paired compute");
                            // Additions only. Revoking or changing an existing
                            // binding requires closing the epoch first.
                            let additive = compute.roots.read().expect("compute roots")
                                .values().all(|old| active.contains(old));
                            if !additive || lyra_protocol::workspace_manifest::validate(&active).is_err() {
                                let _ = reply.send(Outcome::Error("Project changes require a fresh connection".into()));
                                handle.close();
                                break;
                            }
                            let app_for_update = app.clone();
                            let directory = directory.clone();
                            let device = device.clone();
                            let updated = tokio::task::spawn_blocking(move || {
                                remote_workspaces::reconcile_paired(&directory, &app_for_update.projects, &device, &active)
                            }).await;
                            match updated {
                                Ok(Ok(roots)) => {
                                    *compute.roots.write().expect("compute roots") = roots;
                                    app.task.send_modify(Snapshot::projects_changed);
                                    if reply.send(Outcome::Ok(project_mapping(&app))).is_err() { break; }
                                }
                                _ => {
                                    let _ = reply.send(Outcome::Error("Could not reconcile project catalog".into()));
                                    handle.close();
                                    break;
                                }
                            }
                        }
                        _ => {
                            let _ = reply.send(Outcome::Error("Unsupported compute operation".into()));
                        }
                    }
                }

            }
        }
    }

    // Do not admit a replacement epoch while an earlier one can still use
    // the catalog or GPU. Close the snapshot to wake waits and cancel Pi.
    handle.close();
    app.task.send_modify(Snapshot::close);
    dashboard.remove_remote(&app).await?;
    background.abort_all();
    while background.join_next().await.is_some() {}
    while calls.join_next().await.is_some() {}
    drain(&app).await?;
    drop(_shutdown);
    drop(app);
    dashboard.install_local(options, engines).await
}

fn project_mapping(app: &App) -> Value {
    let compute = app.compute.as_ref().expect("paired compute");
    let roots = compute.roots.read().expect("compute roots");
    json!({"projects": roots.iter().map(|(id, root)| json!({"project_id": id, "client_id": root.id})).collect::<Vec<_>>()})
}

// Close admission even if the supervisor drops the epoch before normal
// drain completes. Provider lifetime is deliberately not tied to this guard.
struct EpochShutdown<'a>(&'a App);
impl Drop for EpochShutdown<'_> {
    fn drop(&mut self) {
        self.0.task.send_modify(Snapshot::close);
    }
}

// The outer service owns provider lifetime, including failed startup or
// fatal epoch cleanup. A normal reconnect does not run this guard.
struct HostShutdown(Arc<EngineServices>);
impl Drop for HostShutdown {
    fn drop(&mut self) { self.0.shutdown(); }
}

async fn drain(app: &Arc<App>) -> io::Result<()> {
    // Existing MCP and queue handlers may spawn work that intentionally
    // outlives their request. Keep the exclusive host lease until all such
    // references are gone. The outer supervisor fails closed on timeout.
    while Arc::strong_count(app) != 1 {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Ok(())
}
