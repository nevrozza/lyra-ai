# React dashboard migration (working branch)

This directory is a temporary development entry point, not yet the shipped dashboard.
The existing Rust routes and dashboard remain intact until feature parity is reached.
Do not merge the branch until the old dashboard is removed and the new build is wired
into the executable/release flow.

## Development

Start the existing Lyra on loopback port 8787, then from this directory run
`npm install` and `npm run dev`. The Vite preview listens on 127.0.0.1:5173.
The preview currently forwards reads only. Production will serve bundled static files
from Rust, with no Node server or external browser dependencies.

Architecture:
- React owns component lifecycle and tab navigation.
- Zustand owns ephemeral UI selections and connection state.
- TanStack Query owns server data, per-enrollment/epoch query keys and invalidation.
- Local events and selected-client snapshots are separate transports; global engine
  controls stay local. No global fetch monkey patch.
- No chat history in localStorage. Inactive histories expire from memory.
- Use coalesced revision-triggered invalidation rather than reloading on tab changes.
- Preserve model filter, chat selection and scroll across tab mounts; retain at most eight inactive chat histories.
- Four dependency-free scope/navigation/revision tests passed using Node 22.16.0. Full dependency install/build has not been verified (registry unavailable in the editing environment).

Migration checklist:
- [x] Typed transport, isolated cache keys, navigation, connection lifecycle.
- [x] Read-only projects, archive/group tree and saved history with scoped caching.
- [x] Scoped chat send/stop, request receipts, preserved drafts, mode selection, queued recovery, live status and tool previews (code migrated; integration unverified).
- [x] Project/chat/group editors, folder selection, archive actions, queued tasks, shared CONTEXT.md editor with revision checks, bounded Markdown and basic saved tool details.
- [x] Thinking preferences, task diagnostics, saved tool diffs, decoded live write previews, collapsible project tree and memoized history.
- [ ] Projects: final parity, command approval integration and integration checks.
- [x] Read-only model catalogs and model activity state; basic system telemetry.
- [x] Model load/pin/unload, descriptions, aliases, context/Auto estimates, Code Mode, basic benchmark results and ordered queues, separate export and analysis, server routing and roles, engine controls and RS import (code migrated; integration unverified).
- [x] Detailed V5, Code Mode verification, scenario reruns and long-context tables; lazy runtime profiles, Auto forecasts and separate quality feedback.
- [ ] Models: final UI polish and integration verification.
- [x] Resource budgets and engine autostart settings.
- [x] Owner-only connection preferences, pairing/revocation, engine permission, network viewer toggle, managed Pi runtime inventory/install/remove, Windows launcher actions.
- [ ] System: detailed RAM/GPU charts and integration verification.
- [x] Tools: skill categories, imports, enable/remove, AGENTS.md, scoped MCP journal, local command approvals and modes, MCP JSON editor with revision checks.
- [x] Shell-level local command and connection notifications; reconnect without navigation.
- [x] Structured MCP editor, ordered args, secret fields, tool overrides, reviewed activation, raw JSON support.
- [ ] Tools: final verification.
- [x] Separate React Client entry, owner token transport, pairing/probe, registered projects and local approvals, compute resources and engine controls, MCP configuration reveal (source migrated; not yet served by Rust).
- [x] Client network viewer using only its restricted read endpoint; in-app navigation.
- [ ] Client shared design parity and integration verification.
- [x] Opt-in Rust embedding of both production React entries and content-addressed Vite assets.
- [ ] Reproducible npm lockfile, release integration, typecheck/build and regression tests.
- [ ] Remove old dashboard entry/controllers only after parity; final single PR.

Dependency installation and production build must be verified before release.

## Embedded preview (not the final release path)

After installing frontend dependencies, run:

```sh
cd frontend
npm run build
cd ..
cargo run --locked -p lyra-agent --features react-ui
# Or for the standalone client:
cargo run --locked -p lyra-client --features react-ui -- serve
```

The feature selects the React entry instead of the previous dashboard, including
the legacy `/client-dashboard?device=...` link and the client's `/viewer` entry.
Both applications embed only the explicitly generated files in their executable.
The ordinary Cargo build remains unchanged until migration parity and build
verification are complete. Rebuild the frontend before compiling after edits.
Cargo never runs npm implicitly. The installed binaries do not need a frontend
server or the dist directory.

The embedded dashboard exposes a content revision, and detects updated binaries without automatically reloading the current tab. Old client links never fall back silently to the local workspace.

Performance follow-up: model controls subscribe only to activity metadata, composers only to selected chat control fields and catalog, history does not subscribe to keystrokes, inactive remote snapshot polling is slower, and obsolete online epoch cache entries are purged. Regression tests cover the full history key layout and epoch boundaries.

## Launchers and incremental builds

The temporary developer environment flag `LYRA_REACT_PREVIEW=1` connects the
existing Windows tray build job, macOS app/DMG build and standalone client
launcher to the React build. It does not change ordinary production startup.
The installed macOS updater ignores this development flag until the final
release cutover.

`npm run prepare:ui` requires a reviewed, committed `package-lock.json`. It
runs `npm ci` when dependencies or Node/platform change, typechecks/builds
when inputs change, and verifies output content hashes before reusing a build.
It does not download Node, automatically generate a lockfile, or enable CI.
A clean build currently needs a developer with registry access to generate and
commit the lockfile. Do not remove the legacy UI until this and the real build
are verified.
