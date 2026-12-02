//! Lyra local agent and paired compute host.
pub use lyra_protocol::{client_link, client_pairing, client_tls, client_store, client_connection};

// Existing agent and client share the exact same guarded workspace implementation.
extern crate self as lyra_agent;
mod benchmark;
mod context;
mod ollama;
mod ram;
mod run;
mod server;
mod storage;
mod telemetry;

use std::{path::PathBuf, time::Duration};

use clap::Parser;

#[derive(Parser)]
#[command(about = "Local dashboard for a Pi agent running on Ollama")]
struct Options {
    /// Preferred local model, as shown by `ollama list`.
    #[arg(long, value_parser = model_name)]
    model: Option<String>,
    /// Pi configuration directory managed by the Lyra launcher.
    #[arg(long)]
    pi_agent_dir: Option<PathBuf>,
    /// Local dashboard port (default 8787).
    #[arg(long)]
    port: Option<u16>,
    /// Additional LAN IPv4 address for read-only telemetry (trusted networks only).
    #[arg(long)]
    lan_ip: Option<std::net::Ipv4Addr>,
    /// Startup log supplied by the Windows launcher.
    #[arg(long)]
    startup_log: Option<PathBuf>,
    /// Path to the JSON file for model descriptions and benchmark results.
    #[arg(long)]
    benchmark_file: Option<PathBuf>,
    /// Paired compute listener. Bind an explicit private IPv4 address and port.
    #[arg(long, conflicts_with_all = ["port", "lan_ip", "native_command_sandbox", "benchmark_mcp_seed", "internal_compute_worker", "internal_supervisor_dir"])]
    paired_listen: Option<std::net::SocketAddrV4>,
    /// Local owner-only pairing dashboard port (default 8790).
    #[arg(long, requires = "paired_listen")]
    paired_ui_port: Option<u16>,
    /// Explicit trusted protected Pi runtime; omit to reuse the managed selection.
    #[arg(long, requires_all = ["paired_listen", "paired_entry"], conflicts_with = "paired_install_runtime")]
    paired_runtime: Option<PathBuf>,
    /// Relative Pi CLI entry within the protected runtime.
    #[arg(long, requires_all = ["paired_listen", "paired_runtime"], conflicts_with = "paired_install_runtime")]
    paired_entry: Option<PathBuf>,
    /// Owner authorizes installing official Pi into a dedicated protected runtime
    /// on Windows only if no managed runtime has been selected yet.
    #[arg(long, requires = "paired_listen", conflicts_with_all = ["paired_runtime", "paired_entry"])]
    paired_install_runtime: bool,
    /// Start locally configured RustingStrata for paired compute.
    #[arg(long, requires = "paired_listen")]
    paired_start_rustingstrata: bool,
    /// Use native read-only confinement for local terminal commands.
    #[arg(long, conflicts_with_all = ["benchmark_mcp_seed", "internal_compute_worker"])]
    native_command_sandbox: bool,
    /// Trusted native Codex CLI executable for experimental local Windows confinement.
    #[arg(long, requires_all = ["native_command_sandbox", "windows_sandbox_home"])]
    windows_sandbox_codex: Option<PathBuf>,
    /// Dedicated, credential-free CODEX_HOME, provisioned by the Windows owner.
    #[arg(long, requires = "windows_sandbox_codex")]
    windows_sandbox_home: Option<PathBuf>,
    /// Private lifecycle directory allocated by the local launcher.
    #[arg(long, hide = true, conflicts_with_all = ["benchmark_mcp_seed", "internal_compute_worker"])]
    internal_supervisor_dir: Option<PathBuf>,
    /// Internal trusted Windows AppContainer bootstrap.
    #[arg(long, hide = true)]
    internal_compute_worker: Option<PathBuf>,
    /// Internal read-only stdio MCP fixture.
    #[arg(long, hide = true)]
    benchmark_mcp_seed: Option<u64>,
}

fn model_name(name: &str) -> Result<String, String> {
    if name
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._:/".contains(&byte))
    {
        return Ok(name.to_owned());
    }
    Err("use the name from `ollama list`, for example qwen3:8b".into())
}

use lyra_workspace::data_paths::agent_data_directory as data_directory;

pub fn agent_main() -> std::io::Result<()> {
    let options = Options::parse();
    if let Some(plan) = &options.internal_compute_worker {
        std::process::exit(server::run_compute_worker(plan)?);
    }
    if let Some(seed)=options.benchmark_mcp_seed { return benchmark::tasks::serve_mcp(seed); }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(server::serve(options));
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}

