# [VIP – VIBECODE IN PROGRESS]

# Lyra

Lyra is a local Pi worker runtime and dashboard for Ollama and RustingStrata. Codex owns planning and final acceptance; by default it submits the full settled dependency graph once, and Lyra autonomously runs queued local tasks, dependencies, guarded file changes, independent review, fixes and repeat review through MCP. Manual checkpoints are for unresolved consequential decisions or actionable blockers, not routine handoffs.

### Paired-client mode (experimental, recommended for new remote setups)

Use the Windows PC for protected Pi/model execution and the laptop for
Codex, projects and local MCP, with one authenticated outbound TLS link
instead of SSH. On Windows run `Start-Lyra-Compute.cmd`; on macOS/Linux
run `bash Start-Lyra-Client.sh`, or on macOS build the native window with
`bash Build-Lyra-Client-App.sh` and open `target/macos-client/Lyra Client.app`.
On macOS, `bash Build-Lyra-Client-DMG.sh` packages a drag-to-Applications installer.
The menu-bar item restores the window; closing it keeps local MCP running until Quit.
The Mac client checks GitHub main on startup and rebuilds an approved update locally, like the Windows launcher; see [the update workflow](docs/lyra-client-migration.md#macos-distribution-and-updates).
Open the local owner interfaces and
pair using the one-time bundle. Existing managed Windows Pi runtimes
are reused; first-time installation needs owner consent and installed
Node.js/npm. See [the paired-client workflow and limitations](docs/lyra-client-migration.md#simple-startup-for-windows-compute-and-macoslinux-client).
This is the preferred remote-work setup for new installations. The ordinary
local mode remains unchanged. Legacy SSH setup is under System → Старый
SSH-режим for compatibility and key revocation until the paired flow has
been verified on real devices.

For contributors: `src/server/execution.rs` owns the shared saved-chat and queued Pi execution path (model/context admission, cancellation, runtime observations and outcome). MCP dispatch lives in `mcp.rs`, dashboard chat HTTP handlers in `projects/chat.rs`, and durable queue scheduling in `projects/queue.rs`. Both interactive transports preserve their existing response envelope through `tool_output.rs`; the queue consumes the typed execution outcome directly. Within Pi, `pi/prepare.rs` owns per-run staging and launch capabilities, `pi/dispatch.rs` handles extension tool requests, `pi/process.rs` owns subprocess I/O and teardown, and `pi/outcome.rs` records generation evidence. The main `pi.rs` connects those components without owning their internal state.

## Connect Codex

Start Lyra (on Windows, the repository includes `Start-Lyra.cmd` / `Start-Lyra.ps1`). The default dashboard and MCP server listen on local port 8787. Use the address of your actual Lyra instance if you changed the port.

Ollama can be started from **Модели → Ollama** or through **Start Ollama** in the Windows tray menu. Both start the same local `ollama serve` on `127.0.0.1:11434`. Lyra discovers an already-running Ollama server and only shuts down its own process.

In the local dashboard, select **RustingStrata** in **Модели**. **Запустить** starts its GPU server on an available local port and shows a link to its chat page. Lyra looks for the binary in PATH and Downloads, or you can set its full path. In **Настройки RustingStrata**, choose the model folder while the server is stopped. The setting also controls where the dashboard reads GGUFs and creates links. Existing files stay in their current folders.

Lyra reads `OLLAMA_MODELS` (default `~/.ollama/models`) even when Ollama is offline. **Подключить из Ollama** creates a symbolic link in the selected folder, and **Отключить** removes that link. On Windows, creating symbolic links may require Developer Mode. RustingStrata determines which linked GGUFs it can run.

Once RustingStrata is running, choose one of its models in a Lyra chat or when creating a queued task. MCP `inspect` reports callable IDs such as `rustingstrata::qwen3.5-4b`. Legacy unqualified IDs still select Ollama. Queued tasks retain their original ID and wait when their engine is offline. RustingStrata runs with a configurable server context (8K by default; change it in the engine settings while stopped) and one Lyra run at a time. Smaller explicit Pi windows are logical budgets; they do not shrink the engine's allocated context. RustingStrata uses its own measured hardware profiles for Auto; Ollama retains its measured or estimated context policy. Its model description and Code Mode preference are independently editable in the RustingStrata benchmark panel, and the intelligence-role selector includes both engines. A failed Pi check blocks Work runs until the model is checked again. Ollama continues to support its own VRAM-aware Auto, load/pin controls and benchmarks.

**Быстрый бенчмарк** runs the Ollama context profile and Pi check for the selected models. In **Модели → RustingStrata → Бенчмарки RustingStrata**, it records prompt and generation speed at the server's configured context and checks Pi. The full RustingStrata benchmark also runs the Code Mode comparison, review and long-context retrieval once the Pi check passes. These samples may use a resident model or cached input. A quick run leaves earlier extended results available. Ollama results use `model-benchmarks.json`, and RustingStrata results use `model-benchmarks-rustingstrata.json`. A custom `--benchmark-file` puts the RustingStrata file beside it with `-rustingstrata.json` appended to the original stem.

Open the existing Codex configuration, `~/.codex/config.toml` (on Windows, `%USERPROFILE%\.codex\config.toml`, unless `CODEX_HOME` is configured). Add or update the existing Lyra entry, without duplicating its table:

```toml
[mcp_servers.lyra]
url = "http://127.0.0.1:8787/mcp"
tool_timeout_sec = 3600
```

If Lyra is already configured with another server name, URL, or headers, keep those settings and add only `tool_timeout_sec = 3600` to that server's existing table. If Codex has an explicit `enabled_tools` allowlist, include `enqueue_and_wait` and `await_project_tasks`.

Restart/reconnect Codex after the change and verify the server with `codex mcp list` or the MCP tool list in the client. Lyra now serves the current orchestrator guide through MCP. The server's initialize instructions tell the client to call `get_orchestrator_skill` before delegating a new task; omit `path` for SKILL.md and read references by their relative path as needed. The same files are available via standard `resources/list` and `resources/read` with `lyra://orchestrator/...` URIs. The guide and references are embedded from [.agents/skills/lyra/](.agents/skills/lyra/) at build time, so there is one source of truth per running Lyra version. This is on-demand instructions delivery, not automatic installation of a native Codex skill. Clients that do not honor server instructions may need a short local AGENTS.md rule: "When delegating through Lyra, call get_orchestrator_skill and follow the current guide." The local skill remains available as a fallback. If using a tool allowlist, include `get_orchestrator_skill`. Restart/reconnect after upgrading Lyra.

### Connect MCP servers to Lyra Work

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

See [Codex MCP configuration](https://learn.chatgpt.com/docs/extend/mcp?surface=cli#other-configuration-options). Lyra defaults to loopback. Optional legacy LAN mode exposes only unauthenticated read-only `/metrics` (CPU, RAM, GPU names, load, VRAM and temperature) and `/ram` (physical memory) to actual private IPv4 non-loopback peers. Model catalogs, aliases, GPU identifiers, driver details, process names, dashboard, project data, MCP and all mutations remain loopback-only. For laptop work use the authenticated compute-only mode below.

Benchmark execution has a dedicated `src/server/benchmark_runner.rs` coordinator shared by the dashboard and MCP. Admission, runner isolation and cleanup use the same checks; the original measurement and cleanup errors are retained when both fail. An empty or interrupted RustingStrata context profile no longer replaces an earlier measured profile. A failed run without any new context points is reported as failed instead of continuing with stale evidence. Measurement protocols and separate benchmark stores remain unchanged.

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

Lyra no longer exposes `max_output_tokens` in its normal MCP calls, queued tasks or AI settings. Direct Ollama generation uses `num_predict = -1`; the Pi extension overrides the Ollama-compatible request's finite generation cap. Old saved task prompts with a cap remain readable, but the cap is ignored. The fixed benchmark budget remains separate so benchmark measurements stay comparable. Model context windows and natural provider limits still apply. Normal Pi runs no longer have a fixed 15-minute overall timeout; cancellation, startup timeout and separate benchmark/command timeouts remain. A client MCP wait may expire while a queued worker keeps running.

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

### Code Mode guidance

When Code Mode is enabled, Lyra automatically inserts the short runtime skill at `defaults/skills/lyra-code-mode/SKILL.md` in both Work and benchmark prompts. OFF, Chat and Review do not receive it. The shared result hook appends concise recovery guidance to failed scripts and does not auto-retry, hide failures or modify permissions. Benchmark exports distinguish script failures from nested tool errors. The prompt revision includes the skill and hook; previous results remain readable but cannot be selectively merged with the new revision.

The Models panel remembers the last successful catalog for each inference engine in `model-catalog.json` in Lyra's data directory. The normal connection status remains visible if an engine is unavailable; the list falls back to the last known models, and a successful response (including an empty catalog) replaces it. Select a model in Models to see its benchmark results. The benchmark batch picker is unchanged. Intelligence roles share one list with provider names in parentheses; IDs and execution availability remain provider-specific.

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

The optional runtime collection setting also records queued worker outcomes and existing local workflow reviews in a separate bounded `delegation-quality.json` store (up to 2048 root tasks, 128 follow-up steps per root and 8192 total retained events). Quality observations do not require additional agent calls, separate polling, or benchmark updates. Classify tasks with optional `quality.category` and `quality.complexity` when enqueueing; without metadata the category falls back to the worker role and complexity is unknown. First valid review and eventual local acceptance are distinct from process completion. Corrections are attributed to the original assignment and actual fix executors. Technical failures, blocked/malformed reviews and unreviewed work do not count as rejected quality. Local review is not independent proof of correctness.

The model's Runtime statistics tab shows category/complexity counts, explicit source-specific feedback, correction steps and time-to-local-acceptance. The orchestrator can record its own evaluated verdict with `record_delegation_feedback`; user feedback is recorded from the dashboard. Reported checks require short evidence and are not independently validated by this feature. Mark changed requirements or non-attributable evidence as `not_comparable`; that excludes the task from local review quality aggregates (user feedback takes precedence over the orchestrator), while retaining process and correction history. Each source's explicit feedback denominator excludes its own non-comparable ratings. Export and reset use existing statistics controls; per-engine benchmark exports include only their own descriptive aggregates. No auto-ranking or role changes. Collection starts prospectively; old projects are not replayed. Statistics persistence follows successful queue persistence and is best-effort, so a crash between writes may omit an observation. Direct unqueued chats are not included.

## Legacy remote workspace Node (SSH compatibility)

For new remote setups, use the paired-client workflow above. The SSH
instructions below are retained for existing installations and rollback,
not required for the new client. In the ordinary dashboard, expand
System → Старый SSH-режим to find the old device settings. Do not copy
old project catalogs or SSH credentials into the paired client.

This is the first implementation step for working on a laptop while the desktop
runs the models. Node is an explicit CLI mode of the same executable for now,
not a second model server. It serves a versioned JSON-lines workspace protocol
over stdio. OpenSSH provides encrypted transport and host/user authentication;
Node does not open a new HTTP port or use the unauthenticated LAN API.

The connection probe below verifies the Node protocol independently of Pi. To use it for actual delegated Work, see the compute-only configuration below. Do not register a Mac path as a local Windows project.

### Guided SSH pairing (new installations)

The System → Devices dialog can create a dedicated OpenSSH pairing without
editing the compute PC's general ~/.ssh/config or copying private keys
between machines. This is a local-owner-confirmed enrollment flow, not
network discovery or trust-on-first-use.

1. On a macOS/Linux laptop, enable its OpenSSH server for the intended
   unprivileged account. Open the ordinary local Lyra dashboard, select
   Node, save the workspace policy, and open the pairing details. Transfer
   the displayed SSH username, canonical executable path and Ed25519
   public host key directly to the trusted compute PC. Enter the laptop's
   private IPv4 address and SSH port. If the public host key is unavailable,
   obtain it locally from the SSH server configuration; never accept an
   unverified key from a network scan.
2. On the desktop, open the new laptop pairing section, enter these values,
   and explicitly confirm the host key. Lyra calls the locally installed
   ssh-keygen twice and creates a separate ssh-pairing directory under its
   local data directory, with dedicated Node and tunnel keys, a pinned
   known_hosts file and a private SSH configuration. The generated aliases
   are lyra-paired-node and lyra-paired-tunnel. Their connections use -F
   with this isolated configuration; existing manual aliases are unaffected.
   Private keys never appear in the UI or in the transferable bundle.
3. Transfer the public JSON bundle back to the laptop, paste it into the
   local Node pairing panel and confirm authorization. Lyra checks the
   local host public key and executable path, verifies the saved workspace,
   reconstructs the restrictive authorized_keys entries itself, and appends
   only missing entries to the standard ~/.ssh/authorized_keys file.
   It refuses unsafe file permissions, symlinks, hardlinks, oversized files
   and keys already present with conflicting restrictions. The advisory
   file lock does not coordinate arbitrary external writers. Manual
   authorization with the displayed restricted lines is also available.
4. The Node key has a fixed --node-saved forced command and no forwarding.
   The separate tunnel key has a false forced command, no PTY/agent/X11,
   and a fixed permitted reverse listener at 127.0.0.1:8788. Its direct
   forwarding destination is narrowed to 127.0.0.1:1, not disabled by the
   key options alone. Configure sshd for the chosen account with
   AllowTcpForwarding remote, AllowStreamLocalForwarding no, and GatewayPorts no
   to prohibit direct TCP forwarding, Unix-socket forwarding and non-loopback reverse listeners. Lyra does not change
   sshd_config or restart SSH. Verify this server-side configuration
   yourself; public-key enrollment is not proof of confinement.
5. On the PC select the generated pairing, probe Node, verify the workspace
   and complete the existing protected compute profile. Managed pairing
   requires the generated aliases together and automatic tunnel management.
   Launch with --compute-saved as before.

This flow supports one managed pairing on the PC and a macOS/Linux
workspace owner using the default OpenSSH authorized_keys location.
It does not replace host trust or migrate an already bound compute catalog.

**Rotate or revoke keys:** stop Compute-only on the PC and open the ordinary
local dashboard. In Devices → pairing, use the explicit key replacement
action to create a fresh Node and tunnel key for the same pinned host key,
address, port, account and executable. A complete new generation is
selected atomically; the previous public bundle is displayed for revocation.
The previous private key files are removed on a best-effort basis, with
cleanup errors reported. This is not secure disk erasure; a crash can leave
unused generation files. Keep the data directory owner-private. Retain the
previous public bundle before another rotation; older public metadata
remains in the local pairing directory. A missing or invalid generation
selector does not fall back to old credentials.

On the laptop, paste the old public bundle in the Node pairing panel and
choose Revoke keys. This verifies the host key, blocks all Node admissions
and invalidates active session generations, then removes only the exact
reconstructed restricted entries in the default authorized_keys file.
Other entries are preserved. Different restrictions for the same key,
unsafe files, and detected concurrent modifications are refused; once
revocation reaches the file operation, the Node gate stays closed even
on failure. The file lock is advisory; do not edit authorized_keys
concurrently with Lyra. Stop existing SSH tunnel sessions separately:
removing a public key does not disconnect an already authenticated SSH
connection or remove authorization from other SSH key sources.

To resume, authorize the new public bundle on the laptop, explicitly
re-enable Node access, then verify the saved profile on the PC and launch
protected Compute-only. The project catalog, chat history and token are
unchanged. No automatic authorization, host replacement, Windows laptop
key enrollment or remote administration endpoint is added.
The unencrypted private keys are intended for unattended local operation;
keep the Lyra data directory protected by owner-only permissions/ACLs.
Do not place it inside any authorized workspace.

### Device setup in the local dashboard

Open **Система → Устройства → Настроить** in the ordinary local Lyra
dashboard on each device. These settings are owner-side only; Compute-only
does not expose the dashboard, setup API, token reveal/rotation, or local
administration routes, even through the SSH tunnel.

1. On the laptop select **Ноутбук (Node)**. Enter the absolute project
   directory, optionally enable native read-only checks, and list existing
   project-relative output directories for persistent build writes. Save.
   The owner-selected policy is checked again on every new Node session;
   changing it does not alter an already running session. An unsupported
   native backend cannot be enabled. Windows Node is still file-only.
2. Install/authorize a dedicated SSH key from the desktop on the laptop
   and independently verify its host-key fingerprint. Configure two
   OpenSSH aliases on the desktop: one Node alias with RemoteCommand
   pointing to the absolute path of the laptop's Lyra executable plus
   `--node-saved`, and a separate reverse-tunnel alias without
   RemoteCommand, proxy or extra forwarding. Prefer a restricted forced
   command for the Node key. Keep the SSH server's GatewayPorts set to no.
   For the manual-alias path, SSH keys and host trust are configured manually; the guided pairing section above offers local owner-confirmed key enrollment.
3. On the desktop select **Вычислительный ПК**, enter the Node alias and
   click Проверить. Verify the canonical remote project root, OS and
   advertised sandbox capabilities. Enter the dedicated local Pi runtime
   directory and relative CLI entrypoint (see runtime preparation below),
   select whether to start the configured RustingStrata engine, and save.
   Saving repeats the Node probe and validates any existing catalog binding.
   It creates a cryptographically random 256-bit bearer token if none
   exists; it does not silently replace an existing valid token.
4. Optionally enable the managed reverse tunnel. Both aliases must resolve
   to the same SSH hostname and port, and the tunnel alias must have no
   additional forwardings, proxies or remote command. Lyra starts only
   the fixed reverse forwarding from the desktop's port 8788 to the
   laptop's loopback port 8788. If the managed SSH process exits, the
   local protected Compute-only server remains running and retries only
   the reverse forwarding (2, 4, 8 seconds, capped at 60 seconds; reset
   after the SSH process has lived for at least 120 seconds). The previous
   child must exit before another is started. Each retry revalidates the
   effective configuration of both aliases against the startup snapshot;
   a configuration change or supervision error stops Compute-only and
   requires an explicit local restart. Host-key checking stays strict.
   Startup logs report SSH exit status, retry delay and OpenSSH diagnostics.
   A running SSH process is not proof of tunnel readiness; verify the
   connection and remote bind. No alternate transport or dashboard fallback.
   If disabled, the dialog supplies the manual tunnel command instead.
5. Reveal/copy the token only when needed and transfer it via a trusted
   channel to the laptop. The ordinary settings response excludes it;
   it is not stored in browser persistence. Replacing the token invalidates
   the previous saved-profile credential at the next Compute-only startup.
   The token file is private owner data. Both manual and saved startup enforce
   the same bounded token reader (on Unix, owned by the current user, mode 0600
   or stricter and no hardlinks). Keep Windows local data ACLs restricted and
   never forward the ordinary dashboard port 8787.
6. Stop the ordinary desktop Lyra and launch the built executable with
   `--compute-saved`. The dialog supplies Codex's MCP configuration,
   using LYRA_COMPUTE_TOKEN from the laptop's Codex environment. Start the
   local Ollama service on the desktop if needed. Compute-only always requires
   protected Pi; a missing runtime or invalid profile fails closed. For the laptop, the SSH forced command/RemoteCommand now
   needs only `--node-saved`; it reads the local owner's saved policy.

The profiles are persisted in the local Lyra data directory as
compute-profile.json and node-profile.json; compute-token.txt is separate.
Existing explicit CLI options below remain available for the primary project.
One paired laptop and a serial queue are supported; there is no unattended
SSH key enrollment, remote admin access, or device discovery.
On the laptop, explicitly enable new Node connections in System → Remote
access before probing from the PC (also required after upgrading to this
version). The profile UI and managed tunnel require manual verification on actual
hosts before use. A reverse-tunnel disconnect does not cancel already accepted queued tasks
or automatically resubmit any task. Their separate Node sessions may still
be connected. A lost Node session is not reconnected by this supervisor;
existing cancellation, admission revocation and uncertain-RPC safeguards
remain in force. A disconnect during a task may leave remote file changes
applied; inspect the workspace before explicitly retrying.

### Remote security review: filesystem and worker boundaries

Node now captures the identity of the selected workspace directory when
a session is established. Replacing the directory at the same path does
not inherit that session. Remote reads and AGENTS.md reads reject linked
regular files, symlinks, special files, and mount crossings; Unix reads
open components relative to the captured directory descriptor with
no-follow checks and read from the validated file handle. Linux also
checks descriptor mount IDs and nested mountinfo entries, including
same-filesystem bind mounts. Windows file-only Node checks reparse
attributes, link count, volume and root file identity. Work/Review
negotiation is required before file operations, including single-root
sessions. Local file tools retain their existing behavior.

On macOS/Linux, remote mkdir, writes, edits and directory listing now
use the same captured root descriptor. Directory traversal verifies each
opened component. Directories are created with mkdirat, enumeration uses
fdopendir/fstatat, and file publication uses a random, exclusively created
private temporary file in the checked parent directory. Existing files
are rechecked against their previously read bytes and replaced using
renameat, not modified in place; new files use no-clobber linkat followed
by removal of the temporary name. New files are owner-readable/writable
(0600, subject to umask); replacements preserve ordinary permission bits
but not special mode bits, ACLs or extended attributes. Access revocation
and directory identity are rechecked near publication. The existing
read-before-edit and conflict reporting rules remain intact.

Windows Node mutation and listing still use path-based operations with
additional preflight checks. On Unix, descriptor anchoring removes
symlink-following during these operations, but is NOT a transaction
against arbitrary concurrent local writers: a directory can be moved
after its last identity check, and renameat is not an atomic comparison
of expected file contents. A cancelled operation may have created
directories or published a file. An interrupted create can leave an
orphaned temporary name or a linked destination; inspect before retrying.
The owner must use dedicated project roots and avoid untrusted local
writers, nested mounts, reparse points, or links to sensitive files. Native shell checks are governed by the platform OS
sandbox, not the file RPC: the shell can read data already exposed inside
the approved workspace, including hardlinked files, and approved system
read roots. Linux native checks now refuse nested mounts in the whole
workspace. Native output-root overlap checks use normalized path keys.

On Windows the compute worker is started suspended. Before it resumes,
the launcher verifies the exact newly created AppContainer SID, an empty
capability list, membership in the dedicated Job Object, and pipe-only
inherited standard handles. Failed verification terminates the suspended
child. This does not replace checking Windows ACLs and the platform's
existing AppContainer-readable objects. The inference broker accepts only
client-side function tool definitions and supported inline media, not
engine-hosted tools or external media sources.

The final remote-contour static review adds the following safeguards:
Compute-only registers only the MCP router, retaining its bearer check,
tool allowlist and loopback listener. Node SSH disables inherited
multiplexing, agent/X11 forwarding, local commands and background
forking. Node refuses workspace roots covering the owner home, Lyra
private data or common credential directories (.ssh, .gnupg, .aws,
.codex, .pi), including redirected credential directories detected at
validation time. This is not a comprehensive secret scanner; select
a dedicated project and inspect its contents. Owner-side key mutations
retain the device setup lock until their blocking filesystem operation
returns, even if the HTTP caller disconnects.

Compute-only inspect provides compact model routing evidence and
aggregate hardware telemetry, but not the local skill catalog, raw
benchmark details, Pi startup errors or running application names.
Its delegation-quality observations and feedback now live in
compute-projects/delegation-quality.json, separate from the ordinary
catalog. Project and session IDs are catalog-local. Existing mixed
historical observations in the old file are retained without guessing
their origin or migrating them; the remote quality store starts empty.

Remaining security limitations: Windows handle-relative mutations and
directory enumeration, stronger concurrent-writer isolation on Unix,
actual Windows/macOS/Linux sandbox enforcement and toolchain
compatibility, stronger process-tree teardown and resource quotas,
and independent verification of SSH server forwarding restrictions.
Manual SSH alias configuration remains trusted owner-side input.
No real-host isolation tests have been run. Never treat static review as
proof that a sandbox is effective.

Manual checks for this review: in scratch directories test a replaced
workspace directory, symlink, hardlinked file, Linux bind mount, denied
review mutation, and successful ordinary reads/edits. On macOS/Linux also
check repeated directory listings, recursive mkdir, new-file publication,
existing-file replacement, refusal to overwrite unseen or concurrently
changed content, and cancellation near publication. Check file mode
preservation and temporary name cleanup. Test both providers
with text, function tools and inline images in protected Compute-only.
On Windows inspect the worker's AppContainer SID, capabilities, job
membership and filesystem/network restrictions. Recheck approval,
revocation and cancellation with real SSH sessions. Verify that only
MCP is routed in protected mode, both valid and invalid bearer tokens
behave as intended, local inspection fields are omitted, and the two
catalogs cannot modify each other's quality feedback. Try an inherited
SSH multiplexing configuration and reject home/credential roots before
opening a real workspace. Stop active work and keep backups when
checking key rotation or runtime removal.

### Setup compatibility

The guided pairing/runtime controls are the main setup path. Manual SSH
configuration, runtime paths and CLI launch remain available under
collapsible settings. Saved profile JSON and project identity bindings
retain their existing format. No data migration or deletion is necessary.
All probes and task connections now share the same protocol and workspace
validation, including mandatory Work/Review support. Upgrade both machines
if using an older Node binary. The CLI probe reports the primary workspace's
capabilities and the advertised workspace list, just like dashboard discovery.

### Windows tray: switch to Compute-only without a terminal

Start the usual Windows launcher (Start-Lyra.cmd / Start-Lyra.ps1) and
save the device profile from the ordinary local dashboard. Right-click
the Lyra tray icon and choose **Start Compute-only**. Confirm locally.
Before stopping the ordinary server, the launcher executes the fixed
local `--check-compute-profile` validation command: it checks the saved
token, runtime path, pinned catalog binding, advertised Node workspaces
and managed SSH alias configuration. The laptop must be reachable and
its Node access enabled. If this check fails, the ordinary server is
left running; inspect compute-preflight.log in the local logs folder.

The target mode's port is checked before stopping a ready server and
again before starting its replacement. An occupied port leaves the old
server running when detected before shutdown; if detected after shutdown,
the tray remains stopped. The listener check is advisory: the server
still has to bind its own port. A failed Windows process wait is not
treated as a confirmed exit.

After a successful check, the launcher asks the old child to shut down,
waits up to eight seconds for its exit, then closes the old Windows
Job Object to terminate remaining supervised descendants. It waits for
the previous server to exit before starting a new job with the fixed
`--compute-saved` arguments. The ordinary dashboard port is no longer
served by this instance. Compute-only remains loopback MCP with the
existing bearer-token requirements and protected Pi. There is no new
HTTP listener, remote mode-switch endpoint or arbitrary launcher command.

The tray reports starting, local MCP ready, or stopped. Each child
publishes an atomic readiness marker in its own local startup directory,
including its PID, mode and port; shutdown uses a separate stop marker.
This directory is owner-controlled and must retain private Windows ACLs.
Readiness means the local server reached its startup checkpoint, NOT
proof that SSH forwarding is established or the OS sandbox works.
The managed reverse tunnel now reconnects without restarting the local
Compute-only server. The tray shows the managed SSH process state
(active but unverified, reconnecting with attempt number, or unavailable)
from a best-effort status marker in the fresh local child directory.
Manual tunnels are not monitored. This is not a network reachability
probe or evidence that the remote forwarding succeeded. Use the
logs-folder action for OpenSSH diagnostics. No automatic fallback to
the ordinary dashboard occurs on failure.

Use **Return to ordinary dashboard** to explicitly stop Compute-only and
start the ordinary local dashboard again. **Quit** stops the current mode.
The tray provides a logs-folder action and does not attempt to open the
ordinary dashboard while Compute-only is active. LAN and update settings
are unavailable in Compute-only. Updates require returning to the ordinary
mode first. Update checks preserve the live tray's startup directory
even if it is more than seven days old; stale directories are pruned on
a subsequent uncontested ordinary launcher start, excluding reparse
points. The existing explicit CLI commands remain available on all
platforms.

**Startup preferences (Windows tray → Startup).** Dashboard remains the
default for a new installation. Choose Start protected Compute-only to
remember that mode for subsequent launcher starts (including launcher
updates/restarts). This is separate from changing the current server
mode. The preference is stored in the current user's registry.
Optionally enable Start Compute-only at Windows sign-in: the tray
registers only its fixed installed PowerShell launcher with the explicit
AtLogon flag in the current user's Run key. No elevation, service or
pre-login boot startup is added. The installation's Start-Lyra.ps1
must be updated to this version, including for archive-based installs;
the Windows Run command is limited to 260 characters. Startup uses the
existing build and update-check workflow. A sign-in launch does not
activate or replace a competing session. Choosing dashboard as the
startup preference removes the sign-in entry; Quit only stops the current
instance.

Remembered Compute-only starts directly with the saved protected profile
and existing server-side validation. Unlike a manual tray switch from
dashboard, it does not require the laptop's Node to be online at startup;
the managed tunnel can recover when the laptop wakes. An invalid profile,
missing protected runtime or port conflict never falls back to ordinary
mode. After a successful launcher build, a failed protected startup
keeps the tray available for explicit local recovery. Pending saved
compute tasks may be dispatched on startup under the existing queue
rules; do not enable unattended startup if this is undesirable.

A mode change can interrupt active work and existing compute queue entries
may resume when Compute-only is started. Complete or cancel tasks before
switching when possible; inspect the workspace after interrupted work.
Shutdown is best effort, with job teardown as a fallback, not a guarantee
of rollback or full remote descendant cleanup. Verify the actual tunnel
from the laptop. Both modes retain the existing exclusive server lock.

### Multiple remote projects

In the laptop's Devices → Node settings, keep the existing primary folder
and add additional projects with a name, absolute directory, and optional
native check/build-output permissions per project. Only enabled projects
are advertised. Lyra assigns an opaque identity when a project is added;
enabled roots are canonicalized and must not overlap. Disabled entries
retain their identity and can be re-enabled. Do not change the root of an
existing identity; create a different project for a different directory.
The primary workspace is retained for compatibility with the original
single-project configuration. Up to 64 registered roots including primary
and disabled entries are supported.

On the compute PC, probe the Node again and select the additional projects
that you intend to expose to Codex. Save and restart with --compute-saved.
The existing primary remains selected. Each approved project receives its
own stable Lyra project ID, chat history and queue entries in the compute
catalog. MCP list_projects exposes each selected project's remote_workspace
identity, name and exact native path; the orchestrator selects project_id
and continues to omit workspace. It cannot register a root or change the
mapping. Project paths are not interpreted as paths on the compute PC.

New multi-root Node connections negotiate one exact authorized identity
and root before running any tools, then negotiate Work/Review. The selected
workspace cannot change during the session; file versions and sandbox
policy belong only to that workspace. Single-root explicit CLI Nodes and
saved Nodes with just primary enabled retain the original handshake.
Upgrade both machines before using additional roots. All jobs remain
serial across projects; no parallel remote execution is introduced.

Removing a project from the desktop's selected list and restarting
Compute-only hides it from MCP and excludes its queued tasks from dispatch.
Existing history and pending work remain; pending tasks can resume if
the same identity is approved again. Saving the laptop's Node profile
invalidates all existing sessions, including an idle or running session
for any project. Disabling a project denies future sessions for that
identity without erasing history on the desktop. Re-probe and save the
desktop selection to reflect that change. Policies are checked on each
new Node session; invalid active roots can block Node startup. No project
migration or deletion UI is introduced.

The first startup preserves the existing primary project ID and records
a separate workspace-bindings.json in the existing compute-projects
directory. Bindings persist even for disabled projects. Reusing an old
identity for another path or a bound path for another identity fails
closed. If startup is interrupted between creation of a new catalog
project and its binding write, the next startup refuses an unmapped
catalog rather than guessing; inspect/restore the owner-controlled
catalog and bindings before retrying. Back up these files before
migration and never edit them while the server is running.

Manual validation: create two separate scratch projects, approve both,
and verify distinct project IDs and histories. Read/edit the same relative
filename in each, check that it resolves only in the selected root, reject
an unapproved ID and workspace override, and verify review cannot write.
Disable one project, restart with the updated desktop selection, and
verify its queued work does not run. Re-enable the same identity and
verify its ID/history are preserved. No runtime validation is implied
by the advertised capabilities.

### Manual connection check

Build the current branch on each machine with the current Rust toolchain.
On macOS enable Remote Login for the intended account and authorize the
desktop's SSH public key. Verify the Mac's host-key fingerprint independently
before adding it to the desktop's known_hosts. On the desktop configure a
dedicated OpenSSH Host alias in ~/.ssh/config (on Windows under the user
profile), for example:

```sshconfig
Host lyra-mac
    HostName 192.168.1.25
    User your-mac-user
    IdentityFile ~/.ssh/lyra_node
    IdentitiesOnly yes
    RequestTTY no
    RemoteCommand /Users/your-mac-user/Code/lyra-ai/target/debug/lyra-agent --node-stdio --node-root /Users/your-mac-user/Code/MyProject
```

Use the actual binary and existing project directory; quote paths with spaces
for the remote shell. The SSH configuration is explicit user authorization of
the target account and workspace. For a dedicated key, consider an OpenSSH
forced command for the same Node invocation and restrict forwarding/PTY;
an ordinary unrestricted SSH key still grants that account's normal SSH access.
Do not expose Remote Login to the public internet.

On the desktop:

```powershell
.\target\debug\lyra-agent.exe --node-probe lyra-mac
```

The probe prints protocol, remote OS, architecture, canonical workspace and
capabilities. It does not start Pi, Ollama or RustingStrata. It fails on unknown
host keys, noninteractive authentication errors, invalid protocol replies or
timeouts. You can also use a temporary scratch project and manually run
`ssh -T lyra-mac` (with the alias targeting that scratch project).
Send one JSON object per line, with increasing IDs:

```json
{"version":1,"id":1,"request":{"tool":"hello"}}
{"version":1,"id":2,"request":{"tool":"write","path":"node-smoke.txt","content":"hello\n"}}
{"version":1,"id":3,"request":{"tool":"read","path":"node-smoke.txt"}}
{"version":1,"id":4,"request":{"tool":"edit","path":"node-smoke.txt","edits":[{"oldText":"hello","newText":"hello from Node"}]}}
{"version":1,"id":5,"request":{"tool":"status"}}
```

Each response carries the same ID and version, an ok flag, and result or error.
Close stdin to end the session. Use only a scratch workspace for this check:
the write and edit really change files on the Mac. An existing file must be
read before it can be overwritten. Editing uses the same byte-version checks,
unique replacement semantics and size limits as local guarded files. Paths
must be relative to the granted root; traversal and symlink/junction paths
are refused by the existing guarded resolver. This is not an OS sandbox.
One Node session per user/data directory is allowed at a time; it does not
coordinate with a separate local Lyra process or arbitrary editors. Do not
run those writers concurrently against the same project. An interrupted or
timed-out write may have succeeded: inspect the actual file and reread it
before any retry; a new session starts with no read versions.

### Compute-only server: use Codex on the laptop

This opt-in mode runs Pi and the selected local inference engine on the
desktop, but exposes only remote file tools to the model. The laptop must run
the updated Node version. A saved profile supports multiple owner-approved
projects on one laptop and one serial Node session at a time. No desktop terminal, unrestricted Node shell, worker MCP, Code Mode,
skill assets, direct guarded Git metadata access, or external/launch queue steps
are available. An optional native sandbox can execute read-only checks on the
workspace device. Review can read/list files and use enabled checks but cannot
modify live sources; report unavailable checks as not run. Project roots and the SSH alias are fixed by both owners; a remote client
cannot register a different folder or host.

Stop the ordinary Lyra server first. Keep desktop SSH Remote Login disabled;
no inbound connection to the desktop is required. Start Ollama locally
using its normal executable (not through the laptop). To use RustingStrata,
first configure its executable, model directory and context in the local
dashboard, stop that instance, then add the locally authorized
`--compute-start-rustingstrata` flag to the command below.

#### Prepare the protected Pi runtime on the compute PC

Compute-only now requires a dedicated, owner-installed Pi runtime by default.
This is separate from the laptop's command sandbox: it confines the agent
harness itself on the compute machine. No container daemon, VM, Codex
account or additional inference model is needed.

**Windows guided preparation:** In the ordinary dashboard, open System →
Devices → Compute PC → Prepare runtime. Select latest (the stable registry
tag, resolved at preparation time) or an exact stable Pi version. Lyra
looks for an installed Node.js with its npm CLI (standard Program Files,
Pi's local Node directory, or absolute PATH entries). Use trusted Node.js
22.19 or newer. If npm is missing, install official Node.js locally and
restart Lyra; the guided preparation does not install or update system
Node.js.

After explicit local confirmation Lyra resolves the official
@earendil-works/pi-coding-agent package using the public HTTPS npm registry
and a private temporary npm configuration/cache. It checks the generated
lockfile for registry-only dependencies and integrity fields before
npm ci, checks it again afterwards, and checks the package identity,
resolved version and relative CLI bin entry. Both npm calls disable
lifecycle scripts and bin links; existing npm credentials and Node
environment overrides are not passed through. Registry resolution and
package extraction still trust the installed npm/Node tools and the
upstream supply chain; integrity is not an independent security audit.
An incompatible package or non-registry dependency can fail preparation.

The installer copies the installed node.exe into the fresh runtime,
rejects reparse points, hardlinked files and oversized extracted trees,
then grants ALL APPLICATION PACKAGES RX only on that tree. It never grants
access to the private Lyra data directory. The resulting directory is
published under the fixed sibling LyraAI-runtime next to LyraAI in the
local application data directory. Each installation uses a new directory;
previously selected runtimes are not overwritten or automatically deleted.
Keep the local application data and runtime parent owner-controlled and
do not grant app containers write access through inherited ACLs.

The form selects the newly prepared runtime and its discovered entrypoint.
Save the device profile explicitly to use it. The installed-versions list
discovers existing managed generations by their directory identity and
package metadata, including versions prepared before the inventory was
added. Choose an older installed version and save the profile for rollback
without downloading. Preparing another version does not change a saved
profile or update a running worker.

Remove an unused version explicitly from the same Windows dashboard.
Lyra accepts only a managed generation ID, verifies its fixed parent,
package metadata and regular, nonlinked tree, and refuses to remove
a path overlapping the saved Compute-only runtime. Stop active work first;
the existing server lock excludes a concurrent Compute-only instance.
Manual/custom runtimes, unrecognized or damaged generations and ordinary
Pi are not removed by this action. The list reports recognized generations
whose metadata fails validation. It is not a full sandbox or integrity
test. Deletion is not transactional if a filesystem error interrupts it.
External processes or manually launched tools using these directories are
not tracked: stop those before deletion and do not edit the managed tree
concurrently. No versions are deleted automatically.
Preparation failures are reported in the form and in the local
LyraAI/compute-runtime-install.log. No remote MCP tool can invoke this
installer. The initial download may consume significant disk space and
take time; extraction limits are checked after download, not a disk quota.
The normal Pi installation and its configuration are unchanged.

Windows guided preparation is experimental; it checks the runtime layout
and provisions permissions, but does not execute Pi or prove AppContainer
isolation. Verify actual protected model/tool calls on the PC. On macOS
and Linux, or when using a custom Windows runtime, retain the manual
procedure below.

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

On the desktop, generate a random secret in PowerShell, store it privately
and transfer it to your laptop through a trusted channel:

```powershell
$bytes = New-Object byte[] 32
$rng = [Security.Cryptography.RandomNumberGenerator]::Create()
$rng.GetBytes($bytes)
$rng.Dispose()
$token = -join ($bytes | ForEach-Object { $_.ToString("x2") })
$tokenFile = Join-Path $env:LOCALAPPDATA "LyraAI\compute-token.txt"
New-Item -ItemType Directory -Force (Split-Path $tokenFile) | Out-Null
Set-Content -Path $tokenFile -Value $token -NoNewline
```

Keep the secret out of the repository, prompts and logs. Configure the
existing lyra-mac Node alias and run --node-probe first. Copy the exact
canonical remote workspace from the probe, including its native OS syntax.

```powershell
.\target\debug\lyra-agent.exe --compute-node lyra-mac --compute-root "/Users/your-mac-user/Code/MyProject" --compute-token-file $tokenFile --compute-pi-runtime $runtime --compute-pi-entry $entry
```

Use the same Pi installation/configuration prerequisites as the desktop
launcher. Compute-only binds exclusively to 127.0.0.1:8788. Normal Lyra
cannot bind this reserved port. A data-directory lock prevents concurrent
normal/compute instances for the same account/data directory. The dedicated
compute-projects catalog and immutable alias/root binding prevent an ordinary
restart from running remote jobs against local files. Back up the dedicated
catalog before changing its binding; never repurpose its existing tasks.

Create a second OpenSSH alias on the desktop, for example lyra-mac-tunnel,
with the same verified Mac host/user but without RemoteCommand. Use a
separate restricted SSH key for forwarding if possible. With Remote Login
enabled on the Mac and remote forwarding restricted to loopback (the default
GatewayPorts no), initiate the reverse tunnel FROM the desktop:

```powershell
ssh -N -o BatchMode=yes -o StrictHostKeyChecking=yes -o ExitOnForwardFailure=yes -o ForwardAgent=no -R 127.0.0.1:8788:127.0.0.1:8788 lyra-mac-tunnel
```

This requires no inbound SSH server on the desktop and does not provide
a laptop-to-desktop SSH shell. Keep the tunnel running while using Codex;
close it when finished. Do not forward the ordinary dashboard port 8787 or
either inference engine port. Other local processes on the Mac cannot use
compute MCP without the bearer token.

On the Mac, supply the token to Codex through its environment and configure
its MCP connection, for example:

```toml
[mcp_servers.lyra]
url = "http://127.0.0.1:8788/mcp"
bearer_token_env_var = "LYRA_COMPUTE_TOKEN"
tool_timeout_sec = 3600
```

Set LYRA_COMPUTE_TOKEN in the environment of the Codex process; do not put the
literal token in config.toml. The server requires Authorization: Bearer
on every compute request. Reconnect Codex. Call list_projects to obtain the
automatically created project, then create a Work chat or enqueue a batch.
Omit workspace. Model-facing paths are relative to the Mac workspace; use
ls with "." to list its root. The orchestrator's normal skill is adapted by
compute-only MCP initialize instructions. Actual writes occur on the Mac;
a lost Node connection fails the task rather than selecting desktop files.

#### Native command sandbox (experimental)

No Docker, VM, image, copied project or model runtime on the laptop is
required. Lyra uses a shared native command policy in both Node and local
terminal execution. Commands default to read-only. Serial remote Work can
optionally use explicit persistent build output roots. Guarded file tools
remain responsible for source changes and version/locking checks.

| Workspace OS | Command backend |
| --- | --- |
| macOS | Apple Seatbelt via /usr/bin/sandbox-exec |
| Linux (x86-64 / arm64) | /usr/bin/bwrap with private namespaces and seccomp |
| Windows | Experimental local-only Codex CLI sandbox adapter; remote checks denied |

Linux requires an installed, non-setuid Bubblewrap with working unprivileged
user namespaces, seccomp and --disable-userns support. Both native backends
require a non-root account. macOS uses the system sandbox executable.
Unavailable launchers, unsupported platforms and setup failures do not
fall back to an ordinary shell. The policy is inspired by the native
sandbox architecture of OpenAI Codex (see
https://github.com/openai/codex/tree/main/codex-rs/sandboxing and
https://openai.com/index/inside-the-codex-sandbox/); this implementation
does not embed Codex or require its model API. The optional Windows adapter
invokes the installed Codex CLI's sandbox-only subcommand.

**Remote use:** append --node-native-checks to the Node invocation in the
desktop's SSH alias / laptop's owner-controlled forced command. For example:

```sh
/absolute/path/to/lyra-agent --node-stdio --node-root /absolute/path/to/project --node-native-checks
```

Omit the flag for the existing file-only mode. This is the workspace owner's
explicit opt-in for read-only checks, not permission to execute commands on
the compute server. To also retain build products, pre-create dedicated
output/cache directories inside the project and repeat --node-write-dir:

```sh
/absolute/path/to/lyra-agent --node-stdio --node-root /absolute/path/to/project --node-native-checks --node-write-dir build --node-write-dir .gradle
```

The Node advertises these grants as sandbox_output_dirs. For non-review Work,
run_sandboxed_build can write to those existing subtrees and private scratch;
run_sandboxed_check always remains read-only. New clients negotiate an
immutable review/work session mode with the Node; reviews are denied both
file mutations and build writes at the Node as well as the compute bridge.
Older Nodes remain compatible with file-only/read-only checks; a new Node
requires explicit Work negotiation before granting persistent build access.

Grant only directories intended to hold disposable/generated artifacts, not
source directories, project configuration or secrets. Absolute paths, parent
traversal, overlapping roots, protected metadata components, existing links,
special files and nested mounts are rejected by the policy validation, subject
to the platform's filesystem inspection capabilities. The owner is granting
write access to the entire selected subtree, not just files produced by a
particular compiler. Newly created metadata inside a granted subtree is not
individually filtered. The tree is checked again before each build; keep
other local writers out of the granted directories during builds. No network
or full-access escalation is introduced. Existing tools may still require
additional readable toolchain/cache locations; do not broaden access to work
around a failed build. The Node probe reports sandbox_backend; detection is
not proof that sandbox setup succeeds. The model sees run_sandboxed_check
only when the verified Node advertises the capability.

**Command approval on the workspace device:** In the laptop's local
Devices → Node profile, choose Ask every time (the default, including
existing profiles and explicit --node-native-checks launches) or Allow in
sandbox. Each project has its own setting. This does not enable commands
by itself, widen writable roots, or allow network access. The ordinary
local terminal's approval setting is separate and never transferred.

Keep the ordinary local Lyra dashboard open on the laptop. The System
panel shows the exact remote command, workspace, backend, review status
and writable output directories. Approve once or deny; without approval
within 120 seconds the command is rejected. Running commands, including
automatically authorized sandbox commands, can be stopped locally.
The request and decisions are exchanged through a private, owner-only
mailbox under Lyra's local data directory, with a fresh random ID per
command and no overwrite of an existing decision. The compute MCP
cannot access this mailbox or its local HTTP endpoints. Only one Node
command is active at a time; the ordinary laptop dashboard must run
under the same OS account and Lyra data directory as the SSH Node.
The mailbox is not an OS boundary against another process already
running as the trusted laptop owner. Keep its parent directory private.
Saving approval mode or other Node profile changes invalidates existing
sessions. New sessions use the new policy. Existing profiles default to Ask;
update both machines before using this feature.
Compute-side command RPC allows up to 460 seconds for approval plus
execution, not an increase to the 300-second execution limit.

**Emergency access control:** In the local System panel, click Block remote
access to persistently close the Node gate. It applies to all Node projects
and both saved and explicit CLI Node launches under the same OS user/data
directory. A new or missing gate starts blocked; explicitly enable new
connections on the laptop, including after upgrade. The gate is independent
of native command approval and of normal local Lyra work. No Compute-only
endpoint or remote RPC can change it.

The private node-access.json state is atomically replaced under a separate
owner-side lock; each transition generates a new random generation. Node
captures its generation before loading its profile, checks it before/after
each RPC, polls it while idle or waiting for approval, and requests native
process supervision stop while a command is running. Reopening does not
revive old sessions, even if the gate is reopened before they next poll.
Saving the Node profile also rotates this generation before the new profile
is written; all old sessions are invalidated, even if the save later fails.
No access-state read cache is used. Missing or invalid state during a
session invalidates it. A malformed state cannot be reopened directly;
block again locally to replace it with a known closed state.

This is revocation at the Lyra Node boundary, not a global SSH kill switch:
the existing tunnel, SSH server and authorized_keys are unchanged. Existing
desktop chat history or file content already returned cannot be recalled.
Text-only compute work that does not access Node can continue. A filesystem
operation already in flight can finish; its response is suppressed if the
generation change is observed before the response is sent. There is no
transactional rollback or guarantee against a response already being
written. Native stop remains best effort through the process supervisor.
Queued compute work is not automatically deleted, and a later explicitly
enabled gate can admit new sessions for still-authorized work. Review pending
tasks before reopening. This gate does not protect against a process already
running as the trusted owner or older Node binaries; update both machines,
stop older sessions, and keep the data directory owner-private.

Manual validation: enable access and connect a scratch project; block
during idle, approval, read/write and a long native check. Confirm future
requests/new connections fail, approval cannot start a command, active
processes are inspected for termination, and local Lyra still works.
Restart while blocked, reopen quickly, and verify old sessions do not
revive. Save changed project permissions during a session and verify
only a fresh authorized connection uses them.

**Local use:** launch the ordinary Lyra server with --native-command-sandbox
to route its existing run_command/background command dispatcher through the
same native backend, retaining its usual local ask/allow approval settings.
Local agent MCP and Code Mode are disabled in this opt-in mode to avoid
an alternate command path. Existing launches without this flag retain
their legacy behavior, not native isolation. Local native mode remains
read-only, since persistent build writes have not yet been integrated with
local parallel file ownership. On Windows, explicitly enabling the flag
without the following adapter still refuses startup.

**Windows (experimental, local only):** use an owner-installed, trusted native
Codex CLI executable (not a .cmd shim), with a dedicated credential-free
CODEX_HOME outside every workspace. Provision and verify its elevated native
sandbox yourself first. The adapter targets the current CLI syntax
`codex sandbox --permission-profile :read-only --cd DIR -- COMMAND ...`
(host-selected sandbox, not the older `sandbox windows` spelling). See
https://github.com/openai/codex/blob/main/codex-rs/cli/src/lib.rs and
https://github.com/openai/codex/blob/main/codex-rs/cli/src/debug_sandbox.rs.

```powershell
.\target\debug\lyra-agent.exe --native-command-sandbox --windows-sandbox-codex 'C:\Tools\Codex\codex.exe' --windows-sandbox-home 'C:\LyraSandbox\codex-home'
```

The paths above are examples. Use a separate existing directory, never your
normal authenticated Codex home. Keep the executable, companion binaries,
and config outside project write scope and owner-controlled. The adapter
requests the built-in read-only profile and elevated Windows backend, runs
PowerShell through the sandbox subcommand (not codex exec), and clears the
inherited API-key/token environment. It neither installs Codex nor starts a
model task. A compatible CLI and its local sandbox setup are prerequisites;
there is no automatic retry using ordinary PowerShell. A command requires
individual approval even if local AllowAll is selected. This is NOT a
workspace-only read boundary: the built-in read-only profile may permit
reads outside the project. Its exact filesystem/network behavior, helper
provisioning and cancellation must be verified manually on Windows before
use. The adapter is intentionally not exposed through Node or Compute-only.

The actual project is read in place. macOS keeps its native path; Linux
exposes the original files read-only at /workspace inside the mount
namespace, not a copied tree. Private scratch (HOME and TMPDIR) and
Linux's ephemeral sandbox filesystem are writable; persistent output roots
are writable only for explicitly authorized remote builds. A clean environment and fixed system/toolchain read roots
are used; user-home credentials and arbitrary PATH entries are not passed.
Seatbelt denies operations by default, allows native process execution and
selected read roots, limits signals to sandbox peers, denies network and
hardlinks. Linux isolates user/PID/network/IPC/mount namespaces, drops
capabilities, disables nested user namespaces and filters socket/connect,
io_uring, keyring and BPF syscalls using seccomp. Unsupported syscall ABIs
are rejected. This is a conservative initial policy, not the full Codex
compatibility policy.

Commands may read Git metadata or other files inside the authorized
workspace; the guarded file API's direct .git restriction is unchanged.
Do not authorize a home directory, secrets folder or workspace containing
untrusted host mounts. Standard system/toolchain roots are readable.
Some installed tools (including Xcode, Gradle and user-installed language
toolchains) need more filesystem, IPC, cache or network permissions and
may fail. No unrestricted retry. Results are bounded by the existing
terminal output limit and 300-second timeout. The local process-group
supervisor is reused. Node observes SSH stdin EOF independently of
command execution and cancels pending approval or requests a stop of
the running process group. This requires the Node actually to observe
EOF: a network partition, forced termination or detached macOS
descendant may prevent complete cleanup. A disconnected MCP waiter
does not by itself cancel an independent queued task. Verify actual
process and workspace state before retrying; stopping does not roll back
writes. CPU/memory/disk quotas and complete descendant supervision remain
separate work.

Manual verification on a scratch project before enabling this in normal
use: read a known file; write under TMPDIR; attempt a project-file write,
a write outside the workspace, a hardlink into scratch, an external
network connection and a child process performing those operations.
Verify the actual files and denial outcomes on the workspace host.
For output-write, create a marker in an allowed directory and confirm it
survives; try the same from run_sandboxed_check and review, which must fail.
Check that project source, sibling directories and Git metadata remain
unchanged, and that existing symlinks/hardlinks/mounts in output roots are
rejected. Check missing backend behavior, exit code/output propagation and
cancellation. On the compute PC, continue to verify that run_command,
local MCP, Code Mode and admin routes cannot be reached even with native
checks enabled on the Node.

#### Security boundary and remaining work

Remote file operations remain capability-based. Optional native command
checks add OS confinement on the workspace device. Protected Compute-only
also confines Pi itself on the compute PC with a separate native worker
backend. The Node process uses guarded path resolution,
read/version checks and serialized file sessions. The compute server rejects
desktop command execution in the Rust command dispatcher even if an old
permission setting allows it. Its MCP surface is allowlisted, bearer-gated,
and has no dashboard/admin routes. The model receives only remote RPC file tools and optional native read-only
checks / owner-authorized builds, no local file built-ins, no desktop shell, and no local skills/MCP/Code Mode.
Pi starts in a separate empty temporary directory. Node and server never
fall back to the desktop workspace on errors. The transport is encrypted
through SSH; neither machine exposes an unauthenticated new LAN service.

These controls reduce a compromised Pi's access but are not a guarantee
against OS sandbox or trusted broker/engine vulnerabilities. The installed
runtime, server and engine remain trusted. Use a dedicated unprivileged
compute account where practical, and validate the actual isolation. The existing path resolver is
not a kernel sandbox and cannot eliminate all races with arbitrary local
writers. The SSH configuration, token file and allowed Node root remain
owner-controlled. Do not authorize home directories or sensitive folders.
A separate local Lyra process on the laptop must not write the same project
concurrently.

Next native sandbox steps: validate the Windows local adapter and design a
workspace-scoped Windows Node backend; extend owner-authorized output roots
to local parallel work with file-lock coordination, consider broader
workspace-write policy with protected metadata, granular network and
toolchain/cache permissions, stronger process cleanup, and
runtime validation/hardening of the protected compute worker. No agent command executes
on the compute PC in compute-only mode, regardless of the Node's policy.
Multiple paired devices, automatic host discovery and migration,
and remote search/diff remain future work. Managed client-key rotation
and laptop-side revocation for the same pinned host are available. Native check isolation and compatibility must be validated on real
hosts; do not treat this experimental policy as a hardened security product.

Manual checks for this phase: on a scratch Mac project, verify no-token and
wrong-token requests fail; correct token allows only compute tools. Ask for
a file create/edit/read, verify the real file on the Mac, and verify traversal,
absolute paths, Git metadata access and attempted PC commands are refused.
Review must be read-only. Disconnect the Node mid-task and inspect the
actual file before retrying. Verify normal server cannot listen on 8788
and legacy LAN access cannot call MCP or mutate anything.
