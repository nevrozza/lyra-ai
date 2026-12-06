//! Lyra Compute inference host.
mod benchmark;
mod context;
pub mod comfyui;
mod ollama;
mod ram;
mod run;
mod server;
mod telemetry;

use std::{path::PathBuf, time::Duration};

use clap::Parser;

#[derive(Parser, Clone)]
#[command(about = "Lyra Compute inference host and engine dashboard")]
struct Options {
    /// Preferred local model, as shown by `ollama list`.
    #[arg(long, value_parser = model_name)]
    model: Option<String>,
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
    #[arg(long, conflicts_with = "lan_ip")]
    paired_listen: Option<std::net::SocketAddrV4>,
    /// Private lifecycle directory allocated by the local launcher.
    #[arg(long, hide = true)]
    internal_supervisor_dir: Option<PathBuf>,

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
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(server::serve(options));
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}

