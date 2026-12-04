//! Lyra local agent and paired compute host.
mod benchmark;
mod context;
mod ollama;
mod ram;
mod run;
mod server;
mod telemetry;

use std::{path::PathBuf, time::Duration};

use clap::Parser;

#[derive(Parser, Clone)]
#[command(about = "Local dashboard for a Pi agent running on Ollama")]
struct Options {
    /// Preferred local model, as shown by `ollama list`.
    #[arg(long, value_parser = model_name)]
    model: Option<String>,
    /// Pi configuration directory managed by the Lyra launcher.
    #[arg(long)]
    pi_agent_dir: Option<PathBuf>,
    /// Local Compute dashboard port (default 8786).
    #[arg(long)]
    port: Option<u16>,
    /// Retired legacy LAN telemetry option. Rejected rather than exposed.
    #[arg(long, hide = true)]
    lan_ip: Option<std::net::Ipv4Addr>,
    /// Startup log supplied by the Windows launcher.
    #[arg(long)]
    startup_log: Option<PathBuf>,
    /// Path to the JSON file for model descriptions and benchmark results.
    #[arg(long)]
    benchmark_file: Option<PathBuf>,
    /// Paired compute listener. Bind an explicit private IPv4 address and port.
    #[arg(long, conflicts_with_all = ["lan_ip", "benchmark_mcp_seed"])]
    paired_listen: Option<std::net::SocketAddrV4>,
    /// Owner authorizes first-time installation of Pi for standalone Windows work.
    #[arg(long, conflicts_with = "benchmark_mcp_seed")]
    install_pi_runtime: bool,
    /// Use native read-only confinement for local terminal commands.
    #[arg(long, conflicts_with_all = ["benchmark_mcp_seed"])]
    native_command_sandbox: bool,
    /// Trusted native Codex CLI executable for experimental local Windows confinement.
    #[arg(long, requires_all = ["native_command_sandbox", "windows_sandbox_home"])]
    windows_sandbox_codex: Option<PathBuf>,
    /// Dedicated, credential-free CODEX_HOME, provisioned by the Windows owner.
    #[arg(long, requires = "windows_sandbox_codex")]
    windows_sandbox_home: Option<PathBuf>,
    /// Private lifecycle directory allocated by the local launcher.
    #[arg(long, hide = true, conflicts_with_all = ["benchmark_mcp_seed"])]
    internal_supervisor_dir: Option<PathBuf>,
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
    if let Some(seed)=options.benchmark_mcp_seed { return benchmark::tasks::serve_mcp(seed); }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(server::serve(options));
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}

