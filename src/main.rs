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
    /// Local dashboard port (default 8787); compute-only reserves port 8788.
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
    /// Serve scoped workspace tools on stdin/stdout (normally through OpenSSH).
    #[arg(long, requires = "node_root", conflicts_with_all = ["node_probe", "benchmark_mcp_seed"])]
    node_stdio: bool,
    /// Existing absolute workspace directory explicitly authorized for Node mode.
    #[arg(long, requires = "node_stdio", conflicts_with = "node_probe")]
    node_root: Option<PathBuf>,
    /// Enable disposable sandbox checks on this Node using the trusted local Docker CLI.
    #[arg(long, requires_all = ["node_stdio", "node_sandbox_endpoint", "node_sandbox_image"])]
    node_sandbox_docker: Option<PathBuf>,
    /// Local Docker unix socket or Windows named pipe.
    #[arg(long, requires = "node_sandbox_docker")]
    node_sandbox_endpoint: Option<String>,
    /// Preinstalled trusted Linux image ID (sha256:...).
    #[arg(long, requires = "node_sandbox_docker")]
    node_sandbox_image: Option<String>,
    /// Verify a configured OpenSSH Node alias and print its capabilities.
    #[arg(long, conflicts_with_all = ["node_stdio", "node_root", "benchmark_mcp_seed"])]
    node_probe: Option<String>,
    /// Compute-only server: use this preconfigured OpenSSH Node alias for all project work.
    #[arg(long, requires_all = ["compute_root", "compute_token_file"], conflicts_with_all = ["lan_ip", "node_stdio", "node_probe", "benchmark_mcp_seed"])]
    compute_node: Option<String>,
    /// Exact canonical workspace string reported by --node-probe (remote OS syntax).
    #[arg(long, requires = "compute_node")]
    compute_root: Option<String>,
    /// Local file containing a random bearer token (at least 32 ASCII characters).
    #[arg(long, requires = "compute_node")]
    compute_token_file: Option<PathBuf>,
    /// Start the locally configured RustingStrata engine on the compute PC.
    #[arg(long, requires = "compute_node")]
    compute_start_rustingstrata: bool,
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

fn data_directory() -> PathBuf {
    use std::env;

    if cfg!(windows) {
        env::var_os("LOCALAPPDATA")
            .or_else(|| env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(env::temp_dir)
            .join("LyraAI")
    } else {
        env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
            .unwrap_or_else(env::temp_dir)
            .join("lyra-ai")
    }
}

fn main() -> std::io::Result<()> {
    let options = Options::parse();
    if let Some(seed)=options.benchmark_mcp_seed { return benchmark::tasks::serve_mcp(seed); }
    if options.node_stdio {
        return server::serve_node(options.node_root.as_deref().expect("required Node root"),
            options.node_sandbox_docker.zip(options.node_sandbox_endpoint).zip(options.node_sandbox_image)
                .map(|((docker, endpoint), image)| (docker, endpoint, image)));
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = if let Some(alias) = &options.node_probe {
        runtime.block_on(server::probe_node(alias))
    } else {
        runtime.block_on(server::serve(options))
    };
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}
