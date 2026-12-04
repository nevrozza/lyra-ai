# Application data layout

This layout is intentionally a breaking storage-path change. There is no automatic migration, old-path fallback, or compatibility alias. Move existing state **before** the first launch of the updated application.

## Locate the roots

- Windows Client: `target/windows-client/data/`
- macOS Client: `target/macos-client/data/` (or `data/` in the moved portable folder)
- Linux Client: `${XDG_DATA_HOME:-~/.local/share}/lyra-client/`
- Windows Compute: `target/windows-compute/data/`
- Other Compute hosts: `${XDG_DATA_HOME:-~/.local/share}/lyra-ai/` (temporary-directory fallback if no home is available)

All paths in the tables below are relative to the respective data root. Do not mix Client and Compute data.

## Client

| Old item | New item |
| --- | --- |
| `AGENTS.md` | `agents/AGENTS.md` |
| `skills/` (including hidden skill state) | `agents/skills/` |
| `mcp-servers.json` | `agents/mcp-servers.json` |
| `client-peer/` and `client-peer-1/` through `client-peer-7/` | `connections/` + original directory name |
| `external-api/` | `connections/external-api/` |
| `webui-session/` | `connections/webui-session/` |
| `client-mcp/` | `auth/client-mcp/` |
| `client-browser/` | `auth/client-browser/` |
| `client-projects.json` | `projects/client-projects.json` |
| `client-task-queue.json` | `projects/client-task-queue.json` |
| `client-text-chats.json` | `projects/client-text-chats.json` |
| `node-access.json` | `projects/node-access.json` |
| `node-approvals/` | `projects/node-approvals/` |
| `pi-runtime.json` | `pi/pi-runtime.json` |
| `pi-sessions/` | `pi/pi-sessions/` |
| `connection.log` | `logs/connection.log` |
| `pi-install-*.log` | `logs/` + original filename |

The local MCP server credential is intentionally separate from agent MCP configuration; it is an owner-access secret. The agents folder contains the global instructions, all on-disk skill categories and configured external MCP servers. The orchestrator guide and built-in defaults embedded in binaries remain source-managed. Do not publish this folder: configured MCP servers may contain secrets.

The installed Pi generation directory remains a sibling of the private data directory (on Windows/macOS, `runtime/`; on Linux, `LyraClient-runtime/`). The sandbox must read that directory without reading private data. Do not move it under data. The macOS sibling `cache/` and application/build files also stay in place. Registered user project directories stay exactly where they are.

## Compute

| Old item | New item |
| --- | --- |
| `engine-startup.json` | `settings/engine-startup.json` |
| `resource-settings.json` | `settings/resource-settings.json` |
| `rustingstrata.json` | `settings/rustingstrata.json` |
| `model-catalog.json` | `models/model-catalog.json` |
| `model-aliases.json` | `models/model-aliases.json` |
| `runtime-profiles.json` | `models/runtime-profiles.json` |
| `project-models.json` | `models/project-models.json` |
| `model-benchmarks.json` | `benchmarks/model-benchmarks.json` |
| `model-benchmarks-rustingstrata.json` | `benchmarks/model-benchmarks-rustingstrata.json` |
| `delegation-quality.json` | `benchmarks/delegation-quality.json` |
| `remote-access.json` | `connections/remote-access.json` |
| `client-host/` | `connections/client-host/` |
| `paired-projects/` | `connections/paired-projects/` |
| `connection.log` | `logs/connection.log` |
| `rustingstrata.log` | `logs/rustingstrata.log` |

Existing `logs/` (including Ollama and launcher logs) and `startup/` stay in place. External model weights, paths supplied with `--benchmark-file`, and external engine installations are unchanged.

## Manual move procedure

1. Quit both Client and Compute completely, including tray/menu-bar processes. Do not run old and new binaries concurrently. Back up the entire respective data roots before moving anything; also back up the Client runtime if needed.
2. Create the listed destination directories inside the appropriate data root. On macOS/Linux, create owner-private folders with `mkdir -m 700` and preserve existing file modes (particularly credentials and state files). On Windows, use ordinary directories, not junctions; retain the existing user and machine so DPAPI-protected credentials remain readable.
3. Move each existing item in the appropriate table. Missing optional files can be skipped. Move whole credential and skill directories, including hidden files. Do not overwrite populated destination files blindly if the new version has already started: stop it, back up both states and reconcile explicitly.
4. Loose `node-access.lock`, `project-session-*.lock`, `server.lock` and benchmark `*.json.lock` files need not be moved; the new version creates its locks in the new directories. Retain the JSON state, not just the lock. Abandoned temporary Pi installation directories are not state and need not be moved.
5. Update/build and launch the new applications. Verify saved nodes, project grants, chat history, global instructions, skills, MCP connections and Pi selection on Client; check pairing, engine settings, cached models and benchmarks on Compute. Keep the backup until verified.

If the old global project access state was disabled, moving `node-access.json` preserves that choice. Moving project data but omitting the access state deliberately requires an explicit owner re-enable. Missing agent configuration is initialized only at the new paths. No old-path files are automatically deleted.
