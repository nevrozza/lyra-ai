# [VIP – VIBECODE IN PROGRESS]

# Lyra

Lyra is a local Pi worker runtime and dashboard for Ollama and RustingStrata. Codex acts as a delegation-only technical lead: it owns planning, architecture, worker selection and final acceptance, but does not edit project files or run commands, builds or tests itself. It delegates discovery, implementation, checks, integration, review and fixes through Lyra Client project conversations. Manual checkpoints are for unresolved consequential decisions or actionable blockers, not routine handoffs.

### Optional paired-client access (experimental)

Use a Compute PC for model inference and a Client device for Codex, projects, Pi, guarded tools and local MCP over authenticated TLS. On Windows run `Build-Lyra-Compute-Win.cmd`, open the generated Compute shortcut and enable remote access in the local dashboard's Devices panel; on macOS build the menu-bar launcher with
`bash Build-Lyra-Client-App-macOS.sh` and open `target/macos-client/Lyra Client.app` directly in Finder. The build does not create an Applications shortcut or launch the app. If Client stops during startup, the menu-bar launcher shows the actual startup error. macOS builds and startup restore owner-only mode (0700) on the existing owner-owned data directory without changing its contents. Startup also repairs the fixed data subdirectories (agents, connections, auth, projects, pi and logs). For a portable data permission error, the macOS error dialog offers a copyable, path-specific Terminal repair command; it never recursively changes permissions or ownership. A directory owned by another user or a symlink is rejected. For older builds, quit Client and run `chmod 700 target/macos-client/data` from the repository root if the startup error reports non-private data permissions. The Client UI uses `http://127.0.0.1:8787/` on both platforms. To authorize a new browser (including a browser inside another local application), choose **Copy browser access code** in the tray/menu bar and paste the one-use code into the login page within 60 seconds. The browser remembers its separate owner credential across browser and Client restarts, including rebuilds. Sign in once per browser profile; **Reset browser access** in the tray/menu bar revokes every remembered browser without changing MCP or pairing credentials. Browser storage must be enabled. The Compute dashboard uses `http://127.0.0.1:8786/` without PWA installation. Reopening from the tray attempts to reuse a matching browser tab; unsupported browsers fall back to a normal URL open. macOS tab reuse supports Safari and selected Chromium browsers with optional Automation permission. The whole `target/macos-client` folder is the portable installation: its signed app, private data, Pi runtime, run cache and Cargo build files are siblings. Move or delete the entire folder after quitting, not just the app. Existing Application Support data is left untouched; this change requires a manual build.
On Windows, run `Build-Lyra-Client-Win.cmd` to build the portable Client and its shortcut. Both use the same browser-based React UI and Rust backend; no embedded browser or .NET SDK is required. Windows Client can check GitHub main and rebuild/restart from a clean original Git checkout via **Check for Updates** in the tray; see [Windows build prerequisites and limitations](desktop/windows/README.md). Both mouse buttons open the Windows tray menu.
The tray/menu-bar item opens or focuses the browser tab; closing the tab keeps local MCP running until Quit.
Lyra Client owns the workspace registry, per-project node duties, chat storage, Pi and task scheduling. Its MCP can discover registered projects and paired PCs even while they are offline. Multiple Compute and API nodes can be connected independently.

The Mac client checks GitHub main and builds available updates before starting its local MCP server, like the Windows Compute launcher. While running, updates are checked only from Check for Updates in the menu bar; confirm Install Update once, then a progress panel shows download, build, verification, safe shutdown, installation and restart. see [the update workflow](docs/lyra-client-migration.md#macos-distribution-and-updates).
Open the local owner interfaces and
pair using the PC-generated short code after checking the PC's IP and port. Client-managed Pi runtimes are reused; first-time installation needs owner consent and internet access, not an installed Node.js/npm. Old Compute runtime selections are not automatically imported. See [the paired-client workflow and limitations](docs/lyra-client-migration.md#simple-startup-for-windows-compute-and-macoslinux-client).
Compute is now an inference-only server; its local dashboard mirrors each connected Client's projects read-only. A Compute accepts up to eight independently paired clients over the same listener, each with its own credential, connection epoch and engine-control grant. Select a client in Projects to view its mirror; inference requests share one physical FIFO admission gate. Revoking a device does not revoke other devices. Network dashboard sharing remains an explicit host-wide owner switch. Run a separate Client even when both applications are on the same machine. Toggling remote access does not restart Lyra or its engines. The old SSH transport has been retired; see migration notes below.

The root Cargo.toml is a virtual workspace; all four packages live under `crates/`. `lyra-agent` remains the default package, so after preparing the frontend, ordinary `cargo run --locked` starts the local agent. Cargo artifacts stay in the shared root `target/` directory.

Cargo workspace packages: `lyra-agent` (Compute application), `lyra-client` (standalone owner-side client), `lyra-protocol` (shared TLS/RPC/MCP contracts) and `lyra-workspace` (guarded filesystem and native command primitives). The standalone client has no dependency on the agent package. Both binaries embed the React frontend. Source builds require Node.js 20.19+ or 22.12+ (LTS recommended), npm and Cargo. The normal launchers and macOS app build prepare assets automatically. For direct Cargo commands, first run `npm --prefix frontend run prepare:ui` at the repository root. Installed binaries need neither npm nor a Node server.

For contributors: `crates/lyra-agent/src/server/execution.rs` owns the shared saved-chat and queued Pi execution path (model/context admission, cancellation, runtime observations and outcome). MCP dispatch lives in `mcp.rs`, dashboard chat HTTP handlers in `projects/chat.rs`, and durable queue scheduling in `projects/queue.rs`. Both interactive transports preserve their existing response envelope through `tool_output.rs`; the queue consumes the typed execution outcome directly. Within Pi, `pi/prepare.rs` owns per-run staging and launch capabilities, `pi/dispatch.rs` handles extension tool requests, `pi/process.rs` owns subprocess I/O and teardown, and `pi/outcome.rs` records generation evidence. The main `pi.rs` connects those components without owning their internal state.

## Connect Codex

Start Lyra Client on the workspace device (build with `Build-Lyra-Client-Win.cmd` or `bash Build-Lyra-Client-App-macOS.sh`; then open the generated shortcut or app) and Lyra Compute on the inference device (`Build-Lyra-Compute-Win.cmd` on Windows). Windows launcher builds and app-owned state live separately under `target/windows-client` and `target/windows-compute` (no new Lyra AppData storage); macOS Client uses `target/macos-client`. Quit the relevant application before rebuilding. Rebuilds preserve each `data` directory and the existing Cargo build directories; unchanged frontend assets and dependencies are reused. All three build commands first pull the current Git branch with --ff-only, then build without launching any application. Local tracked changes skip the pull; a failed pull stops the build. Use -LocalBuild on Windows or --local-build on macOS to explicitly build local sources. The Windows builds create shortcuts; the macOS build creates an app. Open the shortcut or app manually after compilation. The Compute shortcut uses the built binary without pulling or compiling. Delete the corresponding build root after quitting to remove its app-owned state; existing AppData files and external model engines are not removed automatically. After switching to this layout, quit the previous Compute and start from the newly updated repository's `Build-Lyra-Compute-Win.cmd`, rather than the old tray updater. The repository containing the private build directories cannot itself be authorized as a Client workspace. Both can run on one PC with independent data directories and loopback ports: Client UI/MCP **8787**, Compute dashboard **8786**, and the configurable authenticated Compute pairing listener **8789**. To pair on the same PC, enable pairing on `127.0.0.1:8789` and enter the generated code in Client. Use Client's MCP configuration shown in its owner UI; Compute does not host a local agent MCP endpoint.

Ollama can be started from **Модели → Ollama** or through **Start Ollama** in the Windows tray menu. Both start the same local `ollama serve` on `127.0.0.1:11434`. Lyra discovers an already-running Ollama server and only shuts down its own process.

In the local dashboard, select **RustingStrata** in **Модели**. **Запустить** starts its GPU server on an available local port and shows a link to its chat page. Lyra looks for the binary in PATH and Downloads, or you can set its full path. In **Настройки RustingStrata**, choose the model folder while the server is stopped. The setting also controls where the dashboard reads GGUFs and creates links. Existing files stay in their current folders.

Lyra reads `OLLAMA_MODELS` (default `~/.ollama/models`) even when Ollama is offline. **Подключить из Ollama** creates a symbolic link in the selected folder, and **Отключить** removes that link. On Windows, creating symbolic links may require Developer Mode. RustingStrata determines which linked GGUFs it can run.

Once RustingStrata is running, choose one of its models in a Lyra chat or when creating a queued task. MCP `inspect` reports callable IDs such as `rustingstrata::qwen3.5-4b`. Legacy unqualified IDs still select Ollama. Queued tasks retain their original ID and wait when their engine is offline. RustingStrata runs with a configurable server context (8K by default; change it in the engine settings while stopped) and one Lyra run at a time. Smaller explicit Pi windows are logical budgets; they do not shrink the engine's allocated context. RustingStrata uses its own measured hardware profiles for Auto; Ollama retains its measured or estimated context policy. Its model description and Code Mode preference are independently editable in the RustingStrata benchmark panel, and the intelligence-role selector includes both engines. A failed Pi check blocks Work runs until the model is checked again. Ollama continues to support its own VRAM-aware Auto, load/pin controls and benchmarks.

**Быстрый бенчмарк** measures fixed 4K performance and native context/memory profiles for Ollama and RustingStrata. The full benchmark additionally measures synthetic long-context retrieval at 25%, 50%, 75% and 90% of the selected window via direct engine inference. Neither run starts Pi. The native long-context report is stored separately from historical Pi/Code Mode results; a quick run preserves earlier extended measurements. Compute no longer exposes agent scenario reruns or local project/MCP/terminal routes, and does not install or launch Pi. Agent benchmarks must be reimplemented on Client. Historical benchmark data is read-only. Ollama results use `data/benchmarks/model-benchmarks.json`, and RustingStrata results use `data/benchmarks/model-benchmarks-rustingstrata.json`. A custom `--benchmark-file` puts the RustingStrata file beside it with `-rustingstrata.json` appended to the original stem.

Open the existing Codex configuration, `~/.codex/config.toml` (on Windows, `%USERPROFILE%\.codex\config.toml`, unless `CODEX_HOME` is configured). Add or update the existing Lyra entry, without duplicating its table:

```toml
[mcp_servers.lyra]
url = "http://127.0.0.1:8787/mcp"
bearer_token_env_var = "LYRA_CLIENT_TOKEN"
tool_timeout_sec = 3600
```

Set `LYRA_CLIENT_TOKEN` in Codex's environment using the MCP token displayed by the Client owner UI. If Lyra is already configured with another server name, update that existing table to match the Client endpoint and authentication instead of adding a duplicate. If Codex has an explicit `enabled_tools` allowlist, include `setup_orc`, `get_orchestrator_skill`, `await_chat_group`, `await_chat_message` and the current Client conversation tools needed by the guide.

Restart/reconnect Codex after the change and verify the server with `codex mcp list` or the MCP tool list in the client. Lyra now serves the current orchestrator guide through MCP. The server's initialize instructions identify the current skill revision and tell the client to call `get_orchestrator_skill` when the installed guide is missing or stale; omit `path` for SKILL.md and read references by their relative path as needed. The same files are available via standard `resources/list` and `resources/read` with `lyra://orchestrator/...` URIs. The guide and references are embedded from [.agents/skills/lyra/](.agents/skills/lyra/) at build time, so there is one source of truth per running Lyra version. For native Codex skill installation or update, say `mcp lyra setup_orc` in Codex after connecting the Client MCP. The tool returns the exact versioned skill bundle and setup instructions. Codex installs/updates the user skill (normally `~/.agents/skills/lyra`), verifies the files and discovery, checks the effective existing server's `tool_timeout_sec` (at least 3600), preserves authentication and other configuration, and checks MCP connectivity. It reports blockers and whether reconnect/restart is required. The MCP server itself cannot edit or inspect Codex's host configuration; the host needs filesystem permission. A saved timeout is not proof that the active session has reloaded it. Normal orchestration uses a single blocking `await_chat_group` or `await_chat_message` with 3300 seconds, repeating the same wait on timeout rather than polling. Re-run setup after a Lyra upgrade; don't reinstall for each task. Clients that do not honor server instructions may need a short local AGENTS.md rule: "When delegating through Lyra, follow the current installed skill or call get_orchestrator_skill if absent or stale. Use only advertised Lyra MCP tools and resources to interact with Lyra itself; never operate its browser UI, call its endpoints directly or access its internal state through shell/filesystem. Authorized project inspection, terminal checks and browser/Computer Use testing of the resulting website remain allowed. If a Lyra operation cannot be performed through MCP, report the blocker and ask the owner. Delegate implementation, routine checks and fixes." The local skill remains available as a fallback. If using a tool allowlist, include `get_orchestrator_skill`. Restart/reconnect after upgrading Lyra.

### Orchestration strategy

In Client project settings, choose Speed, Balanced (default), or Prioritize Compute. The saved project preference is included in MCP `list_projects` as `orchestration_strategy` (`speed`, `balanced`, `local_first`). The embedded orchestrator guide requires coarse dependency planning, compares useful cross-node overlap with coordination costs, and discourages splitting a coherent outcome into tiny chats. This is planning guidance, not a scheduler override: existing project grants, `parallel_allowed`, per-node concurrency, exact model selection and queued tasks are unchanged.

### Connect MCP servers to Lyra Work

For multimodal Godot projects, see the [Godot MCP visual smoke test](docs/godot-mcp-visual-smoke.md) for a live editor/game acceptance checklist and the automated PNG transport contract test.

Open **Серверы MCP** in the local dashboard and add or edit a server using the form or JSON editor. Codex can list connections, propose a new disabled entry using `save_mcp_server`, disable or remove an entry, and test an already enabled connection. Only the local dashboard owner can enable or change an existing connection: review its command/arguments, URL, credentials and tool exposure before saving. Existing enabled connections are retained on upgrade; review them if they were configured by an orchestrator. Enabling a connection authorizes its configured process or HTTP access for future Work runs and explicit tests; it is not the ordinary terminal approval policy. Disabled connections cannot be tested. The test performs MCP initialization and tool discovery without model inference or invoking any tool; HTTP(S) testing requires Node.js on PATH. Settings apply only to future Work runs. Pi takes a fresh snapshot for each Work run, including queued Work. Compatible Pi builds must provide the built-in `builtin:mcp` extension.

```json
{
  "mcpServers": {
    "time": { "command": "uvx", "args": ["mcp-server-time"], "enabled": false },
    "docs": {
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer ${DOCS_TOKEN}" },
      "toolExposure": { "write_document": "hidden" },
      "enabled": false
    }
  }
}
```

Set `enabled` to `true` for servers you want Pi to connect to, or remove an entry to delete it. Local servers use an executable and separate arguments. Remote servers use Streamable HTTP. Put secrets in the Lyra process environment and reference them as `${NAME}`. The dashboard supports header-based authentication. Tool exposure defaults to `direct`; use `hidden` with selected `direct` tool overrides for an allowlist. Check Pi activity for discovery and connection errors. Chat, read-only Review, and the unauthenticated LAN mode do not load these servers.

The MCP timeout defaults to 60 seconds in Codex. Lyra's new waits default to 3300 seconds (55 minutes), leaving room for the enqueue and response within the recommended 3600-second client timeout. This does not change the timeout of a single local Pi run. If an HTTP proxy or client has a shorter request timeout, configure it accordingly or use an explicit `timeout_seconds` below the effective limit. The tools require a client that permits long-running MCP requests.

See [Codex MCP configuration](https://learn.chatgpt.com/docs/extend/mcp?surface=cli#other-configuration-options). Lyra defaults to loopback. Optional LAN mode exposes only unauthenticated read-only `/metrics` (CPU, RAM, GPU names, load, VRAM and temperature) and `/ram` (physical memory) to actual private IPv4 non-loopback peers. Model catalogs, aliases, GPU identifiers, driver details, process names, dashboard, project data, MCP and all mutations remain loopback-only. For laptop work use the authenticated paired mode above.

Benchmark execution has a dedicated `crates/lyra-agent/src/server/benchmark_runner.rs` coordinator shared by the dashboard and MCP. Admission, runner isolation and cleanup use the same checks; the original measurement and cleanup errors are retained when both fail. An empty or interrupted RustingStrata context profile no longer replaces an earlier measured profile. A failed run without any new context points is reported as failed instead of continuing with stale evidence. Measurement protocols and separate benchmark stores remain unchanged.

## Automatic context sizing

Context preferences now use the same provider contract for chat, queued work, retry, benchmark admission and manual load/pin: explicit window, then saved window, then Auto. Ollama checks manual windows (including saved ones) against available model metadata; unavailable metadata is not treated as an unsupported window. RustingStrata checks its upstream context limits. The shared admission planner retains each provider's own memory and residency algorithm. For manual Load/Pin only, Ollama still permits its engine-default fallback if Auto cannot select a window; RustingStrata requires an explicit or successfully selected window. Neither engine silently falls back during inference. The two benchmark stores remain separate.

The saved **Auto** setting (or an omitted `context_tokens` without a saved manual setting) prefers the largest compatible verified window from the full benchmark. A lone worker gets the GPU's usable free memory with 256 MiB of device headroom. A measured peak already includes compute buffers. Without a compatible profile, Auto estimates runner memory from model weights, cache, and compute buffers. The dashboard and MCP use the same budget and estimates. When independent parallel work is ready, the queue shares the budget across distinct runners and accounts for the slots that can share a runner. If the first job cannot fit a shared budget, it can start with the full budget and later jobs wait until enough memory is available. Manual choices remain supported.

`inspect` returns a compact JSON catalog for both providers, with routing evidence in `models[exact_tag]`. Exact-model inspection exposes `auto_context.solo_tokens`, `parallel_tokens`, their source and reason, effective context and a compact benchmark scorecard. Use `details: true` when full benchmark records are needed. RustingStrata does not offer a parallel context. Codex should normally omit `context_tokens` and decide whether concurrency is worthwhile based on those estimates and the task dependencies, rather than impose a small window. Choose task granularity independently of context capacity: use model capability, measured timings and prior outcomes, expected rework, handoff/integration cost, and GPU contention to decide between coherent assignments, smaller sequential steps, or concurrent tasks. No fixed task count or model-specific split rule is imposed. The dashboard Auto setting also shows an estimate for a single worker; ordinary Chat/Work and load/pin use the same policy. Actual context is chosen again at launch, not from the preview.

On an idle model switch, Lyra unloads its unpinned context runners, confirms their removal through Ollama, and samples VRAM again before admission. An already loaded matching window can be reused. Active and pinned runners and external Ollama models are left alone. Idle previews may estimate reclaimed memory; the actual selection is made at launch. If Pi cannot find a window it reports the reason. Native text generation and load/pin can retain Ollama's default with a diagnostic. Multi-GPU estimates use the largest single-device budget. Set `OLLAMA_NUM_PARALLEL` in Lyra's environment to match Ollama's server configuration. An independently started Ollama daemon can have different settings.

## Benchmark profiles

The Dashboard has a single **full context benchmark**. Each point records catalog model size, Ollama's reported runner RAM/VRAM, device-wide NVIDIA VRAM and system-wide RAM baseline, sampled peak and final usage, actual reported context, load time and prefill/generation throughput. System RAM is affected by other processes and OS file caching, so it is not a per-model memory measurement. A cold, isolated run permits a useful peak-minus-baseline estimate; warm-run deltas are not model allocation measurements. Ollama's reported GPU percentage is not independently verified and may be wrong, including for hybrid runners. Old benchmark rows without physical sampling remain readable.

Run the **full context profile** for each model before relying on measured Auto. Lyra unloads its idle unpinned context runners for the benchmark. Unpin resident models, unload unrelated external Ollama runners, and avoid GPU-heavy applications during measurement. The benchmark tests 4K, 8K, 16K and doubling windows up to the model ceiling or the first point that fails verification or exceeds the Auto budget. It refines the boundary with real intermediate windows at roughly 1–2K resolution. The dashboard table shows requested and actual context, the VRAM measurement used by Auto, input/prefill and output/generation throughput, cold launch time, and verification status. The average launch time is computed from completed cold points of the latest profile, not earlier runs. Stop finishes the active measurement and its runner cleanup, skips subsequent contexts, and saves completed points; a stop before the first point preserves the previous profile. A full benchmark then runs the Pi compatibility check automatically, using the freshly saved profile for Auto. Stop skips the Pi stage if it has not begun; an active Pi check finishes and its unpinned runner is released. A failed or unavailable Pi check does not discard the context measurements. Each point uses a cold runner and the same short prompt with a 128-token output budget. GPU samples are taken approximately every 200 ms plus a final sample. A longer workload may require more memory than the measured peak.

Auto uses only successful cold points with matching requested/reported context, credible physical memory evidence and Ollama's near-full-GPU residency signal. It skips verified windows that generate at least 30% slower than the fastest smaller verified window when both runs generated at least 64 tokens. The full benchmark refines this boundary, and existing profiles are evaluated under the same rule. A slowdown is a performance signal and may have causes other than CPU or RAM offload. Profiles are keyed to the installed model digest, Ollama version, GPU UUID/size/driver and visible Ollama environment settings. Full physical profiling currently requires a single measurable NVIDIA GPU. If Ollama is started separately, keep the two environments consistent and rerun the full benchmark after changing KV cache, flash attention, parallelism or hardware settings.

## Storage and history reads

Project and benchmark reads reuse shared JSON snapshots; mutation paths still read the current disk state under their existing locks. JSON replacement now uses buffered serialization, flush and sync before atomic publication. Benchmark updates retain their cross-process lock and separate provider stores (pretty-printed JSON may differ only in trailing whitespace).

Each project store caches at most one history parser checkpoint per view (dashboard and compact MCP). Unchanged logs reuse the checkpoint. Growing logs first stream and fingerprint the old byte prefix, then parse only the appended JSONL records if the prefix matches. This also handles protected history imports that atomically replace a file with the same prefix. The parser retains pending tool/skill state, origin/model metadata and consumed stop notices; synthetic trailing notices are rendered separately. Shrunk, rewritten, malformed or unterminated logs, changed catalog snapshots and changed model aliases fall back to a complete parse or prevent publishing a checkpoint. Prefix validation still reads the old bytes; it avoids JSON decoding and rebuilding historical previews, not all disk I/O. Metadata and prefix fingerprints are best-effort cache checks, not cryptographic integrity or authorization checks. Saved history, preview limits and API formats are unchanged.

## Local generation and task completion

Lyra no longer exposes `max_output_tokens` in its normal MCP calls, queued tasks or AI settings. Direct Ollama generation uses `num_predict = -1`; the Pi extension overrides the Ollama-compatible request's finite generation cap. Old saved task prompts with a cap remain readable, but the cap is ignored. The fixed benchmark budget remains separate so benchmark measurements stay comparable. Model context windows and natural provider limits still apply. Normal Client Pi inference on Compute, API and Open WebUI has no total wall-clock generation deadline. The Client observes substantive text, reasoning and tool-argument SSE deltas, not heartbeats or usage-only frames. After 30 seconds idle it displays a warning; after another 90 seconds it stops the stream and waits for cleanup. Each Compute inference round has a separate 300-second first-token budget for loading and prefill; external first-token requests use 120 seconds. Owner approval and actual tool execution are outside this watchdog. Normal Client Pi Work has no fixed limit on inference rounds, calls per round or total tool calls. Exact per-round authorization, effectful replay rejection, separate completion/MCP/native-check rounds and prepare_write ordering remain enforced. Transport and cleanup deadlines, context/output-size and tool payload bounds, startup checks and benchmark limits remain. A timed-out read-only Work execution with confirmed cleanup can fail normally; any attempted mutation or external tool retains uncertain-outcome recovery. A client MCP wait may expire while a queued worker keeps running. Client Pi Work also detects exact repeated local tool arguments and results, including cycles of 1–8 operations, and repeated natural-language fragments in streamed reasoning/text. Five repetitions warn (tool warnings are appended to the real result; text warnings appear in the UI and can be delivered with the next tool result); three further repetitions stop the worker. New evidence breaks the pattern. Successful mutations alone are not loop evidence; repeated reads are required for mutation cycles. External tool invocations and native checks break the local detector pattern. This is a conservative heuristic, not a semantic judge or total call limit. A stopped loop with confirmed cleanup and known effects fails normally; uncertainty remains locked for inspection.

The Pi extension records the original and overridden token-limit fields at the provider hook (not a captured downstream HTTP request), the last generation input/output token counts, requested and observed Ollama context when available, stop reason and elapsed agent time. Work stores these in `work_progress.diagnostics`; direct calls also emit diagnostic events. A `length` stop with input + output reaching the configured window is classified as context exhaustion; otherwise the original provider output-limit reason remains, without pretending that its cause is known.

The orchestrator's automatic review must use a different resolved model from the implementation step it is attached to; dashboard-created workflows retain their existing same-model option. This check is not a guarantee of reviewer independence across an entire dependency graph. If publishing a finished queue result fails with an internal storage error, Lyra retries publication with bounded exponential backoff (up to 30 seconds between attempts), without repeating inference or tool operations. Persistent disk errors can still leave the task marked Running until storage recovers; a restart preserves the existing explicit interruption recovery policy.

Work agents are instructed to call `finish_task` before their final answer, reporting completed or blocked and their actual checks and remaining work. Lyra records that outcome in `work_progress` but never sends automatic completion-check or continuation prompts. If a worker stops normally without the tool, Lyra returns the original handoff with `confirmation_status: unconfirmed`; an explicit blocked report is still treated as a blocker. A normal stop, even with self-confirmation, is not proof of task acceptance. Provider errors, context/output exhaustion, guarded file conflicts, cancellation and recorded file evidence remain observable. Codex must inspect the result and decide whether to continue; premature stopping is intentionally not solved by a new heuristic.

## Queue work without polling

- `enqueue_and_wait`: submit a settled batch and wait until its work and automatic review/fix rounds complete or require attention. Its `batch` object uses the usual `enqueue_project_tasks` schema and requires a stable `batch_id`. Reuse the same ID and payload only to recover a lost response. New batches retain a versioned content revision (not a cryptographic signature); matching replays return the original task IDs before checking live model availability. A different payload or partially deleted batch with that ID is rejected. Legacy batches without a revision must be inspected by their existing task IDs, not resubmitted. Fully deleted batches are not retained as tombstones.
- `enqueue_project_tasks`: submit without waiting if the orchestrator has independent work to do.
- `await_project_tasks`: wait on existing task IDs or a group; follows automatic rounds and unresolved dependencies, including ready external steps. It can omit completed handoffs already read by passing `known_completed_ids`.
- `get_project_tasks`: inspect status or saved results once. Existing clients can still use its legacy 25-second wait, but the orchestrator skill no longer polls it.

Example combined submission (replace project ID and model tag with values returned by Lyra):

```json
{
  "batch": {
    "project_id": 12,
    "batch_id": "feature-design-v1",
    "group_name": "Feature",
    "tasks": [
      {
        "name": "Design contract",
        "model": "your-installed-model",
        "prompt": "Propose a concrete design contract and report constraints."
      }
    ]
  }
}
```

Example waiting on existing tasks:

```json
{
  "project_id": 12,
  "task_ids": [31, 32],
  "known_completed_ids": [31]
}
```

Wait responses contain `project_id`, the selected `task_ids`, a compact `tasks` list, `reason`, and `attention` entries identifying actions by task ID. `tasks` includes automatic review/fix rounds and unresolved prerequisites relevant to the wait; it does not repeat original worker prompts or workflow configuration (except the prompt for a ready external task).

| reason | What to do |
| --- | --- |
| `completed` | Inspect the completed handoffs; the orchestrator still owns acceptance. |
| `attention_required` | Inspect the listed context/output pause, failure, cancellation, interruption, blocker, or ready external step. Handle it before awaiting the same scope again. |
| `timeout` | Await the same IDs again; no tasks are cancelled or resubmitted. |
| `stopped` | Lyra is stopping; do not assume the task succeeded or automatically resume a user-stopped task. |

All orchestrator inference requires a saved project chat. The former run_model tool is removed; use run_pi in Chat mode for text-only work and Work mode for file work, passing both project_id and project_session_id. Queued tasks create saved chats automatically. Lyra shows live progress and command approvals in the owning project chat. The chat header opens the global Pi command permission settings (Ask or Allow all). The existing single command slot and approval timeout are unchanged. Waiting for a task does not hold a workspace or model slot; the queue runs independently. Closing the MCP connection does not cancel a submitted task. If the combined submission loses its response before you know the IDs, repeat the exact same batch ID and payload or recover the saved IDs with a one-off inspection. Do not create a new batch just because a wait timed out.

Project folders are optional in the dashboard and when creating a project with MCP `save_project`. The first chat or task gets a project-specific internal workspace under Lyra's data directory, where Work can use `mkdir` with a relative path. To work in a specific location such as Desktop, register that location in project settings. Ordinary chats use the current registered folders as soon as they are added. For a new destination, create a folderless project and a saved Work chat before queueing implementation. Its first guarded mkdir may create a new directory at an authorized absolute path under an existing parent, or a relative child of the empty internal workspace. With no queued work and no existing internal contents, Lyra atomically registers this directory as the only project workspace. Finish the bootstrap run; subsequent runs use the new root. Existing directories are registered explicitly; existing internal contents are not relocated.

Keep design/architecture decisions with the orchestrator. Separate acceptance checkpoints only for consequential unresolved decisions; otherwise submit the settled dependency graph together. Automatic waiting does not delegate design decisions to local workers.

### New project defaults

New projects registered through the Client UI or MCP use a snapshot of the already configured Compute nodes, API connections and signed-in Open WebUI session (Chat + Work). External models can receive project data, instructions and skills; disable the grant-all switch when creating a project manually or revoke individual grants in project settings. Existing projects and revoked grants are not migrated, newly connected nodes do not inherit access to existing projects, and pairing by itself is not a grant. Parallel work is allowed and sandboxed native checks default to enabled where supported; each native command and external worker MCP call still requires approval. Existing folder registration still requires owner approval. The CLI's explicit flags are unchanged.

### Code Mode guidance

Client Work offers an optional `lyra_codemode` tool alongside ordinary guarded tools. In Client → Agents → Agent tools, the global Code Mode switch (enabled by default) controls all providers for new Work executions; it does not change running sessions or legacy Compute benchmark settings. Models choose whether to use it; Chat and Review do not expose it. The tool uses the installed official Pi QuickJS package with only guarded text reads and directory listings, a 30-second deadline, 64 MiB sandbox heap, 32 nested calls and bounded text output. The confirmed parent call remains pending until the terminal tool event; nested requests must match that parent. No writes, shell, external MCP or completion are reachable. If the installed Pi package is incompatible, use direct tools. Historical Compute benchmark reports and flags remain historical; they do not prove Client Code Mode performance.

The Models panel remembers the last successful catalog for each inference engine in `data/models/model-catalog.json`. The normal connection status remains visible if an engine is unavailable; the list falls back to the last known models, and a successful response (including an empty catalog) replaces it. Select a model in Models to see its benchmark results. The benchmark batch picker is unchanged. Intelligence roles share one list with provider names in parentheses; IDs and execution availability remain provider-specific.

RustingStrata models can now have their own persisted context. An explicit task override wins over the model setting, then the legacy server default. Lyra calls the upstream admin `/api/load` with the exact model and `options.ctx` before a reserved Pi run or benchmark, reusing an already matching load. The engine must confirm the model and window; unsupported endpoints and mismatches fail rather than silently running a different configuration. The server default is a compatibility fallback, not a measured Auto result. Dynamic hardware-aware Auto (including MoE), pin/unload, concurrency and full benchmark parity remain separate work.

RustingStrata also exposes the existing chat Thinking selector (On/Off, as a request to the model's template rather than a guarantee that every architecture emits no reasoning). Its Pi checks and agent comparisons use the saved setting. Separate benchmark export and editable analysis endpoints are available at `/model/rustingstrata/benchmark/export` and `/model/rustingstrata/benchmark/analysis`; the shared dashboard presentation is deferred to the UI PR.

Sequential multi-model benchmarks are supported through `/model/rustingstrata/benchmark/batch` (`models`, `quick`) and `/model/rustingstrata/benchmark/batch/stop`. A failed runner stops the remaining batch. The speed measurement starts system RAM/VRAM sampling before model preparation and records preparation time and reuse separately. This is not an isolated per-process memory profile; no Auto admission estimate uses it yet.

The existing MCP `start_benchmark_batch` also accepts a batch consisting entirely of RustingStrata model IDs. Mixed-provider batches are rejected explicitly.

RustingStrata model actions support load, pin and unpin. Its single resident runner is protected by a model+context pin for Lyra operations. Unpin allows replacement, not a timed eviction. The dashboard Unload button explicitly restarts the entire RustingStrata engine with no weights loaded, after confirming the selected model is resident and the engine is idle. Its tooltip warns that all engine models are unloaded. MCP still rejects unload, and there is no automatic restart timer. The existing explicit engine Stop remains available. Dashboard metrics expose separate RustingStrata residency state. Direct external requests to the engine are not coordinated by Lyra.

The Ollama/RustingStrata selector uses the same segmented buttons as Chat/Work. Both providers share one Models list, model settings, residency controls and benchmark panel; analysis drafts and batch selections stay scoped to their provider. RustingStrata's engine/file management is separate. Unsupported Auto and scenario reruns are not simulated; its single-window measurements use the same table with honest system memory deltas, not a cold Auto profile. The unload warning is retained.

RustingStrata Auto now uses its own multi-window cold context profile (quick/full benchmark). The explicit benchmark may restart the engine between points, never while Lyra has active work or a pin. It measures independent physical VRAM and generation rate, uses the same VRAM headroom and 30% slowdown criterion as Ollama, and rejects old single-window measurements, changed local GGUF/executable/GPU identities, and unverified windows. No GGUF metadata-based estimate fallback or MoE-specific calculation yet; run a benchmark or select a manual window. Physical deltas are a proxy, not a per-runner GPU residency report. External engine clients are outside Lyra admission.

The context profiling prompt is calibrated with `/tokenize`, and a point is eligible only when observed input fills at least 95% of the configured window, at least 64 output tokens are generated, and the reported training context allows that window. This is needed for lazy KV allocation. Verified cold points, including compatible resident allocation, are the only memory evidence used. Actual speed and memory measurements require a running supported engine/GPU.

RustingStrata Auto uses the same short speed fixture, 30% slowdown threshold, GPU budget and window search as Ollama. RustingStrata also fills at least 95% of the window in a separate request to verify lazy KV memory. The short probe is saved as `speed_probe`, the full-window sample retains its actual timing and physical peak. Legacy profiles remain readable but require remeasurement before Auto can use them. Both providers use a 300-second Pi compatibility timeout. Explicit tool refusals are reported separately; Gemma4 in the current RustingStrata special runner rejects native tools, so use Ollama for agent tasks until upstream support exists.

## Development roadmap

Planned, not yet implemented as new features:
- Adaptive execution pipelines: choose decomposition and review depth based on task, capacity and cost; avoid mandatory fixed pipelines.
- Durable task checkpoints and recovery: verified progress, files, remaining checks and resumable handoffs; build on existing interrupted-task recovery.
- Optional isolated Git worktree mode for parallel/risky tasks; retain direct mode and non-Git projects.

Task-specific machine-verifiable completion contracts are deferred for now.

Local Review uses read-only file tools. Without a read-only native command sandbox, Review terminal commands (including background checks) always require exact per-command owner approval, even with the global Allow All preference. The approval panel explicitly identifies the unconfined command. Approval does not turn an ordinary shell into a sandbox: only run non-source-mutating checks, and report unavailable verification. Compute-only continues to deny desktop shell commands altogether.

## Runtime profiling

When runtime collection is enabled, Lyra captures a baseline before preparing a worker and samples the shared telemetry cache while a profiled task is active (a four-second ticker, skipping missed ticks). This works with the dashboard closed, including Compute-only. Dashboard and runtime sampling share cached snapshots and duplicate observations are ignored. No extra inference requests, model loads, benchmarks, or per-sample disk writes occur. Ordinary telemetry probes do have overhead, and very short tasks may have no usable in-run sample. Idle or disabled collection does not trigger background probes. Device-wide RAM/VRAM remains diagnostic evidence only; corrections still require matching provider/runner identity and context, and never reduce benchmark-derived memory requirements.

## Real delegation quality

The optional runtime collection setting also records queued worker outcomes and existing local workflow reviews in a separate bounded `data/benchmarks/delegation-quality.json` store (up to 2048 root tasks, 128 follow-up steps per root and 8192 total retained events). Quality observations do not require additional agent calls, separate polling, or benchmark updates. Classify tasks with optional `quality.category` and `quality.complexity` when enqueueing; without metadata the category falls back to the worker role and complexity is unknown. First valid review and eventual local acceptance are distinct from process completion. Corrections are attributed to the original assignment and actual fix executors. Technical failures, blocked/malformed reviews and unreviewed work do not count as rejected quality. Local review is not independent proof of correctness.

The model's Runtime statistics tab shows category/complexity counts, explicit source-specific feedback, correction steps and time-to-local-acceptance. The orchestrator can record its own evaluated verdict with `record_delegation_feedback`; user feedback is recorded from the dashboard. Reported checks require short evidence and are not independently validated by this feature. Mark changed requirements or non-attributable evidence as `not_comparable`; that excludes the task from local review quality aggregates (user feedback takes precedence over the orchestrator), while retaining process and correction history. Each source's explicit feedback denominator excludes its own non-comparable ratings. Export and reset use existing statistics controls; per-engine benchmark exports include only their own descriptive aggregates. No auto-ranking or role changes. Collection starts prospectively; old projects are not replayed. Statistics persistence follows successful queue persistence and is best-effort, so a crash between writes may omit an observation. Direct unqueued chats are not included.

## Dashboard workspaces

The dashboard opens in Projects by default. Models, System and Tools are separate views so the current task is not competing with every settings panel. Overview retains the adjustable combined layout. The selected view and Overview panel disclosure are saved locally; focused views always expand their panels. Switching views never stops work. Pi Runtime has its own panel in System, and application lifecycle actions remain owner-local. A terminal approval request remains visible in the header and returns to its chat. The paired client uses the same graphite/lime visual language.

## Global task queue

Local and authenticated client submissions share one host FIFO. The host persists the admission number in the job catalog and a shared `queue-order.json` high-water mark. Ready jobs execute in submission order regardless of device; blocked dependencies, external steps and disconnected or revoked workspaces do not occupy the head. Retries and automatic workflow children join at the tail. Direct Chat/Work requests wait in the same order while their request is alive. An unavailable engine does not let newer ready jobs jump ahead; start the engine or cancel the blocking job. Explicit local Ollama parallelism remains possible only for consecutive eligible tasks when resource admission permits it. Protected client execution and cross-scope work remain serial. Older jobs without tickets retain deterministic ordering; their original inter-device arrival order cannot be reconstructed.

## Protected remote execution

Paired access replaces the retired SSH transport. Enable or disable the listener
in the ordinary Lyra dashboard without restarting the server. The compute PC hosts the
models and protected Pi, while the client owns the project directories,
approvals and the local MCP endpoint. Each project must be explicitly
registered on the client. A remote task cannot execute arbitrary commands
on the compute PC or fall back to its filesystem. See the
[paired setup guide](docs/lyra-client-migration.md) for pairing, runtime
provisioning and macOS distribution.

### Migrating an old SSH setup

The old SSH CLI options, device profiles, reverse tunnel and pairing UI
are no longer supported. Stop old processes and revoke the dedicated Lyra
SSH public keys on the laptop, including any previous rotated keys; review
the old local pairing records to identify them. Remove only Lyra-specific
authorized_keys entries and stop existing authenticated tunnels. Updating
Lyra does not edit the OS SSH configuration or revoke already issued keys.
Remove the old LyraAI.ComputeOnly sign-in entry if configured. If the
ordinary Windows launcher reports a retired saved mode, explicitly change
the old Launcher Mode registry value to dashboard before launching it.
Do not enable the ordinary dashboard as an unattended fallback.

Old project catalogs, profiles and credentials are left untouched. Do not
copy old compute-projects into `data/connections/paired-projects` or reuse their project IDs:
the new catalog is bound to the authenticated client identity. Register
each intended workspace again; keep any historical data needed separately.

### Prepare the Client Pi runtime

See [the data layout and manual move guide](docs/data-layout.md) before first startup after upgrading from the flat data layout. No automatic migration or fallback reads are performed.

Pi runs on Lyra Client, not on Compute. In Client's Settings → Pi Runtime, confirm installation or check for updates. Lyra downloads the newest compatible official Node LTS (at least 22.19) and official Pi package automatically. Node releases are shared under `runtime/node/<version>/`; each `runtime/pi-<version>-<id>/` generation contains only Pi and its dependencies and pins a Node release. System Node.js is not used for provisioning. Each Node archive is checked against the SHA-256 manifest from nodejs.org over HTTPS. Existing versions are not overwritten or removed while running sessions may still use them. Windows, macOS and supported Linux clients use the same owner-local installer with their respective OS confinement. On Windows and macOS the selected generation is stored under the portable Client's `runtime/` directory, separate from private `data/`. Installation validates npm registry integrity entries, disables lifecycle scripts and verifies protected CLI and extension startup before selecting the new generation. Windows grants read/execute only on the newly prepared runtime; no project or private data ACL grant is added. No automatic installation of system Node or runtime replacement on startup occurs.

**Manual preparation:** Create a directory containing only trusted runtime files. It must contain
a native Node.js executable (node.exe on Windows, node on Unix) and the
installed Pi JavaScript CLI and its dependencies. Use the same Pi package
and compatible Node version as your existing working Lyra installation;
install/copy them manually into this dedicated runtime, not from an agent.
Do not place projects, model weights, SSH keys, API keys or Lyra data there.
The CLI entrypoint must be relative to the runtime directory. Consult the
installed package's package.json bin field rather than guessing the entry.

Example Windows configuration (adjust the package path to your actual
installed Pi package):

```powershell
$runtime = 'C:\LyraRuntime'
$entry = 'node_modules\<installed-pi-package>\dist\cli.js'
# After placing node.exe, the Pi CLI and its dependencies in this directory:
icacls $runtime /grant '*S-1-15-2-1:(OI)(CI)RX' /T /Q
```

The ACL grants ALL APPLICATION PACKAGES read/execute access to the dedicated
runtime only. Never apply it to your home, project, model directory, system
drive or ordinary Lyra data. Preserve owner control of the runtime and do
not grant app containers write access there. Each run creates a fresh
capability-free AppContainer profile, grants its SID access only to a new
temporary run directory, verifies the process has an AppContainer token
before resuming it, and places it in a kill-on-close Job Object with one
active process and a 4 GiB committed-memory ceiling for that job. Windows
refuses further memory commitment above the ceiling; this is not a
working-set/VRAM cap and does not limit the separate model engines.
The helper also watches the original compute server process handle,
checking PID and creation time before launch; unexpected server death
triggers worker termination even for a manual CLI launch outside the tray.
No network capabilities or loopback exemptions are added. The OS's existing
AppContainer-readable objects remain accessible. 64-bit Windows 10/11
with working AppContainer/job support is required.

On macOS use the same dedicated runtime layout with native node and Pi
dependencies; the backend is a restrictive Seatbelt profile. On Linux
(x86-64/arm64) it uses Bubblewrap with private namespaces and seccomp; the
same prerequisites as the native command sandbox apply. The selected
runtime is mounted read-only and the per-run directory writable. Standard
system/runtime read roots remain accessible. These profiles are experimental;
a compatible installed Node/Pi version and actual OS enforcement must be
verified on the compute host.

All protected workers start Node with a 2048 MiB V8 old-generation heap
limit, independent of model context and output-token limits. This does
not cap external buffers, other heap regions or total native allocations;
macOS and Linux do not have the Windows hard committed-memory limit.
The limits are fixed conservative defaults, not user-configurable yet.
Ordinary Pi and the separate Ollama/RustingStrata engines are unchanged.

The worker starts with a cleared environment, private HOME/temp directories,
no model-engine URL or API key and no access to the remote workspace except
the existing guarded RPC. A trusted Node preload multiplexes chat-completion
HTTP requests over Pi's private stdin/stdout channel. The Rust server
selects a fixed numeric loopback provider endpoint and exact admitted model,
attaches the upstream credential, rejects unsupported fields and remote
media URLs, and forwards bounded streaming chunks. No new listener or
arbitrary proxy is exposed. One upstream request at a time; a cancelled
connection may block a retry until its idle I/O deadline. No generation-token
cap is introduced by this transport.

Pi receives a copy of only the current chat's JSONL history and generated
run data, not a writable path to the persistent catalog. After process exit
the server checks the staged regular file, its link count, size and JSONL
format and compares the previous history before atomically importing it.
Saved history is therefore updated at the end of a run in protected mode;
early-aborted runs may lose uncommitted history. Remote file changes are
not rolled back. The temporary directory and Windows profile are cleaned
up on normal exit; hard process termination may leave private run data
or an unused profile. Keep the compute OS account unprivileged.
After protected Pi stdout closes, Lyra closes its remaining stdin,
waits up to five seconds for exit, and on timeout requests termination
and waits up to another five seconds. Unconfirmed termination is reported
as an error and does not import history on that path. Stderr draining
after exit also has a five-second deadline; per-run pipe tasks are
cancelled on early return/drop. There is no new overall generation
deadline or automatic task retry. These are teardown safeguards, not a
guarantee of rollback or cleanup after every OS-level failure.

The configured mode is reported in startup logs and MCP list_projects.
There is no raw Pi retry when protected startup fails. Compute-only always
requires a protected Pi runtime; the old --compute-legacy-pi opt-out has
been removed. Ordinary local Lyra is still available for trusted local
development. The desktop command dispatcher remains denied in Compute-only.

Manual validation before normal use: confirm protected Pi actually starts
and streams with both providers; exercise one guarded remote file task and
a resumed saved chat; verify direct local-network connections, writes
outside the run directory and attempts to read an unrelated private file
are denied using a locally controlled diagnostic worker in a scratch setup.
On Windows also confirm the AppContainer token, job membership, runtime
read-only ACL and absence of unexpected app-container network grants.
Verify unavailable backends fail closed. No actual Windows/macOS/Linux
execution or isolation test has been performed for this implementation.

For a custom runtime, start ordinary Lyra with the explicit
`--paired-runtime` and `--paired-entry` options alongside the locally
chosen paired listener. Manage RustingStrata in the ordinary local dashboard. Never expose the ordinary
dashboard or model engine as a substitute for the paired link.

### Security and verification

The client pins each authorized project root. Guarded file tools reject
path escapes, sensitive roots and linked or special files, and preserve
read-before-edit conflict checks. Native checks require the supported OS
sandbox and local owner policy; review is read-only. Protected Pi uses a
separate worker sandbox and a bounded inference broker. Compute's owner
interface is loopback-only; its network listener uses the authenticated
paired transport. The local MCP token is distinct from the pairing token.

These controls are not proof of OS isolation. On real devices verify
pairing and revocation, project registration, both inference engines,
file edits and review, approval/denial of native checks, disconnection
and cancellation, and refusal of unauthorized workspace access and
desktop commands. Check that the ordinary dashboard remains local and
The optional network dashboard is available through the authenticated Lyra Client only. It does not open a separate LAN HTTP(S) port or issue browser viewer keys. Windows path-based filesystem mutations,
concurrent local writers and platform sandbox/toolchain compatibility
remain important limitations. No real-device verification is implied.

Client projects, groups and chats can be archived and restored in the Working / Archive tree. Archived conversations are read-only, including through MCP. Only archived history can be permanently deleted; this never deletes the project's working directory. Project archiving preserves node configuration but removes active access until owner restoration. Each Client group has a revisioned shared CONTEXT.md (up to 8192 UTF-8 bytes) stored in Client metadata, not in the project directory. Seed it with create_chat_group's optional context field; read/update via get_group_context and update_group_context, using a compare-and-swap revision. Current notes are included when Work starts or Chat is admitted. Grouped Work tools can read and update, Review reads only; archived notes are read-only and deleted with their group/project. Notes are data, never a permission grant; do not store secrets because authorized external models receive them too. The Client exposes projects, groups, chats and Work messages through MCP: `create_chat_group`, `create_chat`, `get_project_chats`, `get_chat_group`, `await_chat_group`, `send_chat_message`, `await_chat_message`, `cancel_chat_message` and `resolve_chat_message`. Initial messages can have explicit dependencies and run across eligible nodes when the project permits parallel execution. Conversation IDs and execution receipts survive restarts; unknown outcomes freeze further dispatch until resolved. An authenticated orchestrator may close an uncertain message as failed with `resolve_chat_message` after conclusive inspection; the original error and inspection are preserved, and no active project session may be present. No rollback or automatic replay. Internal execution queues are not an orchestrator-facing workflow.

Client graphs can dispatch to additional paired PCs after explicit per-project grants. Each node has a separate synchronized manifest and retains local settings. One guarded session per registered project is enforced with an OS file lease; tasks on different projects and nodes can overlap. The original Compute dashboard and primary legacy chat/task paths remain available.

### Diagnosing file-tool streaming

In Client Work, write/edit technical details show the number of observed SSE argument fragments, bytes, and time to the first model and argument fragment. Times are Client observations from the inference request, not hidden model reasoning or a measured prefill phase. A single argument fragment means no incremental argument delivery was observed; it does not identify which upstream component buffered the call. Compare Client connection logs (`work stream`, `prepare_write to next inference`) with Compute logs (`engine response HTTP`, `first engine body bytes`, `engine body completed`). Compute HTTP chunk counts are not token counts. No prompts, paths or argument contents are added to these diagnostics. To compare engines/models, run the same non-sensitive fixture in a disposable project, requesting a sufficiently long file via write, and compare the saved technical details. Preview is display-only, bounded; guarded writes still execute only after complete validated calls. The Compute mirror intentionally excludes file payloads.

### ComfyUI connection (initial diagnostics)

In Client → Agents → Agent tools → ComfyUI, enable the local connection, enter the port (default 8188), save, and choose Check connection. The owner-only probe reads fixed `GET /system_stats` and `GET /prompt` endpoints on IPv4 loopback, displays version, RAM/VRAM and queue size, and does not send prompts or start/unload models. Client does not install or launch ComfyUI. Remote Compute-hosted ComfyUI, workflow management, image generation, and coordinated GPU reservation are follow-ups; this settings panel is not yet a generation mode. No arbitrary URL, redirects or proxy are used.
