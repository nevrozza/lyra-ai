# Lyra Client migration

> **Current workflow:** use the [short-code pairing and network viewer](#current-short-code-pairing-and-network-viewer) section below. Earlier rollout notes describing JSON enrollment bundles, separate pairing windows and HTTPS on port 8791 are historical.

> **Current status:** the paired client is the supported remote architecture.
> The SSH transport, old setup UI and CLI entry points have been removed.
> Earlier sections below document implementation history, not supported SSH
> setup instructions. For current setup see Simple startup, macOS distribution
> and updates, and the migration checklist at the end.

This is the migration contract for the separate desktop client. The first
change extracts the existing workspace and MCP transport seams. It does not
introduce a network listener or replace the working SSH deployment.

## Target topology

- **Compute host:** existing Lyra, model engines, queue, protected Pi and
  inference broker. Only its locally authorized compute RPC surface is
  reachable by a paired client. Ordinary dashboard and administrative APIs
  remain local.
- **Workspace device:** a separate Rust client binary with a small local UI,
  local MCP endpoint, project registry and native workspace tools. No local
  inference engine, Pi runtime, SSH server or reverse tunnel is required by
  the new transport.
- **Codex:** always uses the same loopback MCP endpoint on the workspace
  device. The client initiates and maintains one authenticated, encrypted,
  full-duplex connection to the compute host. Both directions of RPC share
  that connection; long MCP waits must not block workspace requests.

## Connection and security contract

Use an established TLS implementation with a pinned host identity. Pairing
must transfer a high-entropy one-time credential and verify the host identity
out of band (a single copyable pairing bundle is preferable to multiple
settings). A short numeric code alone is not a trusted TLS identity or a
sufficient unthrottled credential. Persist device credentials privately on
each host, never in the browser or project. The owner can revoke a pairing.
Do not implement custom cryptography, accept arbitrary certificates, expose
ordinary MCP/admin endpoints on the network, or fall back to plaintext.

A connection has a fresh epoch. Multiplex correlated MCP calls and logical
workspace sessions with bounded frames, bounded concurrent calls and
backpressure. Reserve capacity for workspace responses while long MCP
requests are outstanding. Disconnection closes logical workspace sessions
and cancels pending command approvals. Reconnection is automatic for
transport availability, not automatic replay of requests or file mutations.
An uncertain mutation is reported as such; old tasks must not acquire access
to a different workspace or device.

The local MCP adapter remains loopback-only, with Host/Origin checks and
local caller authentication as appropriate. Do not let a remote compute
host invoke project creation, grant paths, change local approval policy,
or run arbitrary commands on the workspace device. Reuse the current
guarded file/version checks, native command confinement and owner revocation.
Compute-side Pi remains in the existing protected runtime. A transport
migration is not a reason to grant it more privileges.

## Projects

The workspace device owns the path and its durable identity. A local
orchestrator can explicitly create/select a project with an absolute
workspace path, subject to the local path policy; the UI also permits manual
selection. MCP itself does not automatically transmit the current Codex
working directory. Use an explicit workspace argument or local integration
that supplies it rather than guessing a path.

Reuse the same Lyra project for the same approved directory. Persist an
immutable device/project identity and keep tombstones when access is revoked.
Detect replacement of the directory and require renewed local authorization.
The first binding cannot be reassigned by the compute host. On compute,
catalogs and tasks are scoped to that device/project identity, not to
desktop-local filesystem paths. Project creation must not require restarting
the compute server or editing a compute profile.

Workspace registration and file/command authority are distinct from transport
pairing. Pairing a device is not permission to read its whole home directory.
Project creation by local Codex must not allow the compute peer to extend
the approved scope. Start with one paired client and a serial queue.

## Migration order

1. **Foundation (implemented):** separate guarded Node session execution
   from the stdio adapter; make compute-side Node sessions accept logical
   async streams; keep bounded frame encoding, monotonic request IDs,
   immutable Work/Review selection and uncertain-outcome handling. Split
   MCP JSON-RPC dispatch from HTTP response encoding; existing HTTP
   authentication and Compute-only tool validation remain in place.
2. Implement the authenticated full-duplex link, connection lifecycle and
   logical stream adapter. The shared `client_link` multiplexing layer and
   `client_pairing` credential primitives, the `client_tls` authenticated stream adapter,
   `client_store` and `client_connection` are implemented. The paired compute listener now uses the existing protected execution
   application, MCP dispatcher and compute-side workspace adapter. The
   standalone workspace client now implements the first end-to-end adapters. Never route the listener through the
   ordinary dashboard.
3. Add the separate client executable and loopback MCP/UI. Connect the
   existing guarded workspace execution via the new link, initially using
   approved projects. Show connection and errors, not an optimistic online
   status based only on socket establishment.
4. Move project binding/creation to the client and reconcile the compute
   catalog dynamically. Support multiple client-selected projects without
   restarting. Make project identity stable across reconnects; don't
   silently migrate old SSH-bound tasks.
5. Simplify the host UI to enable/disable compute access, pair/revoke device
   and view status. Client UI exposes pair/connect, project list, local MCP
   configuration and approvals. Remove SSH-specific setup only after the
   new path has been manually verified on both machines.

No new transport is activated by step 1. The existing SSH mode and data
format remain available, and no existing catalog is migrated. The proposed
network, UI and project-creation changes require subsequent implementation
and real-host validation.

## Shared wire protocol (implemented, not activated)

The existing Cargo package now also exposes a library, so the future client
binary can use the same Rust types without depending on the compute binary.
The transport is a length-prefixed RPC stream rather than requiring WebSocket
framing. The `client_tls` adapter supplies an authenticated TLS stream before calling
`Link::start`. Shared heartbeat and reconnect supervision are now provided;
network discovery and application listener integration remain pending.

Each frame is a four-byte unsigned big-endian byte length followed by a UTF-8
JSON envelope containing `version: 1` and a request or reply. IDs increase
strictly within each request direction and replies correlate by ID. The
client sends MCP requests; the compute host sends open/close workspace and
workspace RPC requests using client-approved project identifiers. The
receiving application still validates MCP tools, session mode, project
identity and individual workspace operations.

The reader never waits for a handler to finish. Each direction supports four
outstanding calls, with separate bounded request and prioritized reply
queues. The frame limit is 32 MiB + 64 KiB to accommodate the existing Node
frame envelope; a partially received or unwritable frame times out after
30 seconds. Each idle writer emits a heartbeat after 15 seconds; a reader
that receives no frame start for 90 seconds closes the epoch. Handlers must
dispatch independent calls without blocking their receive loop and must
observe the connection closure signal. Unexpected replies, queue overflow,
invalid direction/version and ambiguous in-flight cancellation close the
whole connection epoch. Callers must inspect actual state before retrying.
This deliberately does not replay a queued or transmitted request after
disconnect; transport reconnection will create a fresh Link.

Pairing offers expire after five minutes, contain a random 256-bit enrollment
token, numeric endpoint and SHA-256 certificate fingerprint, and are copied
as one JSON bundle. Redemption is one-use and generates an independent
256-bit device token. The host must serialize redemption and persistence,
and TLS must validate the pinned certificate before any token is sent.
The TLS adapter implements certificate generation, authentication and in-memory
revocation; the shared credential store supplies durable private identity/token storage.
A lost enrollment response requires local revocation and a new pairing offer.

## TLS adapter (implemented, not activated)

Use rustls via tokio-rustls, with the ring provider, TLS 1.3 only, ALPN
`lyra-client/1`, no early data and no TLS session resumption. The compute
owner generates a self-signed certificate for the fixed logical server name
`lyra-compute.local` and persists the certificate and PKCS#8 private key
before accepting connections. The name is not looked up in DNS: the client
connects to the numeric endpoint in the trusted pairing bundle.

The copyable JSON bundle wraps the previous enrollment offer and the public
certificate DER (base64url). The client checks its SHA-256 fingerprint and
uses that certificate as its only trust anchor with the normal rustls
certificate, signature, name and validity verifier. After the handshake it
also compares the actual peer leaf with the exact paired certificate before
sending an enrollment or device secret. There is no custom certificate
verifier, system trust fallback or plaintext mode. The bundle itself must
be transferred via a trusted owner-to-owner channel. A changed certificate
requires new local authorization.

The bounded authentication exchange runs inside TLS before RPC begins.
Enrollment consumes an in-memory five-minute offer, generates an independent
device token and requires a durable host persistence callback before
acknowledging. The client also persists the peer certificate and token before
starting its Link. Enrollment and normal RPC use the same connection.
Subsequent connections authenticate with the saved token.

The Host admits one handshake/connection at a time, globally spaces attempts
by at least one second and applies a ten-second asynchronous handshake
deadline. The listener must also bound accepted sockets; a hostile peer can
still monopolize the handshake slot, so this is not denial-of-service
protection. Persistence callbacks are synchronous and not subject to
preemptive async timeout. They must be small, atomic, owner-private writes.
A failed store update latches the live host closed to new authorization
until successful local clearing. If enrollment acknowledgement or client
persistence fails, revoke on the host and issue a new offer.

Local revocation clears the token and offer in memory and signals the active
link to close. The application must observe closure, stop workspace sessions
and drop HostLink; already accepted operations are not rolled back. A disk
revocation failure must be resolved before restarting, as an old persisted
token might otherwise reload. The application must keep its owner-private
credential store alive while the host is running and use the explicit revoke
operation with its clearing callback. The listener and UI integration and
real-host validation remain pending. No new port is opened in this change.

## Credential storage and connection lifecycle (implemented, not activated)

Use an existing, absolute, owner-controlled application data directory.
`HostStore::open` and `ClientStore::open` create separate private child
directories (`client-host` and `client-peer`) with an exclusive cooperating
process lock. The host stores its certificate, private key and optional
enrolled token as one atomic record. The client stores its endpoint, pinned
certificate and token as one record. Missing host credentials generate a
new identity; invalid records fail rather than silently regenerating or
falling back to plaintext. Do not copy these stores between devices.

On Unix, the child directories and files are owner-only (0700/0600 or
stricter), with ownership, type, link-count (files) and no-follow checks.
They are not encrypted at rest; macOS Keychain is not integrated. On Windows,
the record is protected by user-scope DPAPI, without UI or machine-wide
decryption flags. Reparse points are rejected at the child directory and
file handles; owner-controlled parent ACLs are still required. DPAPI is
not protection from an already compromised owner account. Writes stage
in the same directory, sync the file and atomically replace the record
(and sync the directory on Unix). The application must not accept a
remote path for the store. Parent directory integrity and same-account
local writers remain outside this threat boundary. There is no secure
erase or backup rollback protection.

The host record survives restart with the same certificate and device
token. Clear the host enrollment via `Host::revoke(|| store.clear())`;
forget the peer on the client only after stopping and joining its
supervisor. Never change these records while another instance is active.
A newly enrolled token has a new stable device identifier (domain-separated
SHA-256 of the high-entropy token); the host exposes the authenticated
identifier on HostLink. Future project catalogs must scope by this ID,
not by an address, display name or untrusted request parameter.

`run_host` consumes an explicitly owner-bound listener and an owner-opened
store, authenticates one socket at a time and drives one connection handler.
It does not expose a dashboard or install routes. The OS accept backlog can
still be saturated by a malicious peer; this is not DoS protection.
`run_client` initiates the outbound connection using saved credentials and
retries with a 2–60 second exponential backoff; the delay resets after two
minutes of stable authentication. It can reuse the fresh enrollment link.
Every reconnect is a new epoch: stale handles cannot submit calls and
no request or mutation is replayed. Idle heartbeat traffic detects a
silent/half-open connection without consuming a request slot.

Both supervisors signal closure, give the application handler up to five
seconds to complete cleanup and stop supervision on a cleanup error or
timeout. The handler is responsible for closing workspace sessions and
cancelling approvals, including joining any child tasks before returning.
A timeout is not proof that arbitrary external work has stopped. Status
reports authentication, not model/MCP readiness. The owner must use the stop
channel and join the supervisor before changing credentials.

The next application integration must wire these components into an actual
compute-only listener, the standalone client and local MCP, with guarded
workspace adapters, project registration, owner UI and runtime validation.
The old SSH mode remains unchanged.

## Experimental paired compute host

The existing lyra-agent binary now accepts an explicit owner-only mode:

```text
lyra-agent --paired-listen 192.168.1.10:8789 --paired-runtime <absolute-runtime-directory> --paired-entry <relative-pi-entry>
```

Use the PC's actual private IPv4 address (or loopback for local development).
The address and port are examples, not defaults. This mode holds the common
Lyra server lock and requires the same protected Pi runtime as SSH compute.
It starts no ordinary dashboard, HTTP MCP, SSH tunnel or LAN telemetry.
A separate local-only pairing dashboard is available on port 8790.
Ollama must be available locally; optionally add
`--paired-start-rustingstrata` to start the configured engine. No new port
opens in normal Lyra or legacy Compute-only mode.

From an interactive local terminal enter `pair` to generate the copyable
one-time pairing bundle, `revoke` to revoke the enrolled device, `status`
to inspect the transport status, and `quit` to stop. Treat the displayed
bundle as a secret. Do not copy it into logs or send it through an untrusted
channel. Redirected input/output cannot enroll or revoke via these commands.
The owner UI now provides the same pair/revoke actions; the terminal commands remain optional.

After authentication the client must send `Projects` as its first RPC
(within 30 seconds), containing zero to 64 previously locally approved
projects with stable IDs, names and canonical workspace strings. The host
reconciles an isolated catalog under `paired-projects/<authenticated-device-id>`
and sends an OK acknowledgement with numeric project ID mappings after initialization. The client must
wait for that acknowledgement before forwarding MCP. The initial manifest may be extended in that epoch; removals or changes to existing bindings require reconnect. The host
never interprets remote paths as local files. Removed IDs remain tombstones;
old SSH or ordinary catalogs are not migrated. A partial failed catalog
publication is fail-closed, not a guessed binding.

MCP calls reuse the existing Compute-only tool and project allowlists,
queue, context admission, protected Pi and inference broker. OpenWorkspace
selects a client-approved ID and returns a nonzero session ID; Workspace
passes the existing versioned Node request and reply envelopes; CloseWorkspace
ends that logical session. The compute adapter checks the remote hello's
exact root and capabilities and negotiates Work/Review. An uncertain or
unclosed workspace session closes the whole connection epoch. The client
must implement the same guarded workspace tools and independent local
authorization; it must never accept arbitrary new paths from the host.

On disconnect, the host closes the execution snapshot, wakes waits and
cancels work. It joins handler/background work and waits for remaining
application references before permitting a replacement epoch. The current
supervisor's five-second cleanup deadline can stop the host rather than
reconnect if draining is slow; it is not proof of OS process teardown.
Already-applied file changes are not rolled back; previously queued but
not executed jobs may resume under existing queue rules after reconnect.
Managed engines now belong to the outer host and survive successful epoch
teardown. Transport status alone is not MCP readiness.

The standalone client, its local MCP/guarded workspace adapter, dynamic
project updates, pairing UI and real-host validation remain to be implemented.
This experimental host is not yet a complete usable two-device workflow.

## Standalone workspace client (experimental)

Build the second binary from the same package; the main agent remains the
default Cargo run target. Both binaries share the exact same guarded Node
implementation, not a second file-tool/sandbox codebase.

```text
cargo build --locked -p lyra-client --bin lyra-client
lyra-client pair --slot 0
lyra-client add-project /absolute/path/to/project
lyra-client serve
```

On the compute PC start the paired compute host described above and type
`pair` in its owner terminal. Paste the resulting bundle into the client's
interactive `pair` command (not command-line arguments). The client saves the
peer and drops the enrollment link; `serve` uses that saved pairing and
maintains a single outbound connection. For development on a single machine,
choose distinct bind addresses/ports. The application opens no SSH server
or model engine on the workspace device.

The client uses a separate owner data directory: macOS `target/macos-client/data` (or the moved portable folder's `data`), Windows `target/windows-client/data`, or Linux `${XDG_DATA_HOME:-~/.local/share}/lyra-client`. Old Application Support and AppData installations are not imported or removed. The process holds the
credential store lock across configuration commands and service execution.
Add an existing absolute directory (optional `--name`), list with
`lyra-client projects`, and disable with
`lyra-client disable-project <id>`. These commands require the service to
be stopped for now. IDs are random and persistent. Disabled entries remain
as tombstones; no overlapping roots or silent directory rebinding. Stored
OS directory identity uses device/inode or Windows file ID plus birth time
where available; it is not a cryptographic guarantee against inode reuse.
The client pins live directory handles across connection epochs and passes
the pinned handle into the existing Node engine. A replaced directory is
refused. The first release does not provide automatic repair/reassignment.

Open the owner link printed by `serve` in an interactive terminal. The
minimal local web UI shows actual connection/manifest readiness, projects,
local MCP configuration, a persistent global workspace access switch, and
command approvals. Access starts disabled: enable it explicitly in the UI;
changing it rotates the local access generation and closes the old link.
When disabled, the manifest contains no projects. File operations are
available only within explicitly registered directories. Native offline
read-only checks are opt-in per project via `add-project --native-checks`;
each command requires the owner's UI approval. Persistent native build
outputs and unrestricted shell execution are not enabled.

The local HTTP server binds only 127.0.0.1 (default port 8787; change with
`lyra-client serve --port <port>`). Compute's loopback dashboard defaults to 8786; the authenticated pairing listener defaults to 8789 and supports 127.0.0.1 for a Client on the same PC. The owner UI uses an ephemeral separate
bearer token in the startup URL fragment; the browser removes the fragment
from the address bar. Do not share that URL. UI configuration is available
only to the owner with this token. The independently persisted local MCP
bearer token is shown only on owner request and never forwarded to compute.
The MCP adapter validates Host/Origin and supported MCP protocol headers,
and forwards JSON-RPC only after the manifest acknowledgement. Use the
configuration displayed by the UI, for example:

```toml
[mcp_servers.lyra]
url = "http://127.0.0.1:8787/mcp"
bearer_token_env_var = "LYRA_CLIENT_TOKEN"
```

Set LYRA_CLIENT_TOKEN in Codex's environment using the value shown by the
owner UI. Local JSON requests are capped at 2 MiB and calls at one hour.
Lost/uncertain calls are not automatically replayed. A logical workspace
session has one blocking worker and at most one in-flight Node request;
the link driver stays independent so MCP waits cannot block file responses.
On disconnect or access revocation the worker's cancellation flag is set,
its input closed, and cleanup joined before reconnect. If cleanup cannot
be confirmed, supervision stops instead of opening a competing session.

This is the initial end-to-end implementation, not a runtime-verified
release. Pairing and project registration are still terminal actions,
the UI is a local web page rather than a packaged native window, and
project changes currently require stopping the client/reconnecting.
Codex-driven project registration/creation, owner setup UI, streamlined
host launcher/runtime preparation and removal of the legacy SSH mode
remain subsequent steps. Verify actual TLS, filesystem behavior,
revocation, command confinement and Codex interoperability on real hosts.

## Live project registration

The workspace client now owns a live, persistent registry. In its local
UI, add an existing absolute directory directly, or approve a pending
request from Codex. The local MCP adapter adds the `register_project`
tool to the compute tool list:

```json
{"root":"/absolute/path/to/current/project","name":"Optional name"}
```

Codex creates missing directories using its own local tools first; MCP
does not implicitly know Codex's current directory. For an already
registered, unchanged directory the tool returns the existing numeric
Lyra `project_id` once synchronized. For a new directory it returns
`approval_required`; the user approves the exact canonical directory in
Lyra Client, then Codex calls the tool again. Pending requests expire
after five minutes, are bounded, and do not grant any access before
approval. Registration requested through MCP grants file access only,
not native command checks; the compute peer cannot call this local tool
or approve requests. Owner UI registration can explicitly opt into
native read-only checks with approval.

The local registry publishes additions over the existing authenticated
link, including while a workspace request or MCP wait is in flight.
The compute host only accepts additive manifests with identical existing
bindings. It persists new catalog entries, then publishes the new
authorization map atomically and returns client-ID to numeric-project-ID
mappings. The client validates these mappings, keeps its old workspace
guards and reports a project ready only after acknowledgement. A failed
manifest update is not silently treated as success. Existing project
IDs and tasks retain their bindings.

Disabling a project rotates the local access generation and closes the
old connection; a fresh epoch advertises only the remaining enabled
projects. This intentionally interrupts active remote work, rather than
allowing a revoked session to continue. Neither process needs a manual
restart for project additions or removals. The CLI remains available
for offline administration. Pairing is now available in the owner UI; automatic
Codex working-directory discovery, a native packaged window, simplified
host setup, and legacy SSH removal are not part of this change.

Both devices need the updated manifest acknowledgement protocol. No
automatic migration of ordinary/SSH catalogs is performed. The live
flow still needs compilation and real two-device verification.

## Owner pairing dashboards

Start the paired compute host with the managed Windows runtime selection
(or explicit protected-runtime launch options). Its pairing dashboard binds only 127.0.0.1:8790 (override
with `--paired-ui-port`). Start `lyra-client serve` on the laptop, even
before it is paired. Both processes print a private owner URL at interactive
startup. Open each URL on its own device; the random per-process fragment
credential is independent of the device enrollment and local MCP tokens.

1. In Lyra Compute, click **Создать код сопряжения**.
2. Copy the five-minute single-use bundle to the laptop using a trusted
   channel and paste it into Lyra Client.
3. Click **Подключиться**. The client persists its peer and uses the same
   enrolled TLS link for its first project manifest; it then reconnects
   automatically with the saved credentials.
4. Explicitly enable workspace access on the laptop. Pairing never
   automatically grants a new PC the previous peer's workspace permissions.

The host UI has only pairing status, offer generation and revocation
routes, with strict loopback Host/Origin checks and the owner credential.
It does not expose inference, project files, desktop commands or the
ordinary dashboard. Client-side pairing and forgetting are serialized by
a bounded owner command actor; disconnecting the browser does not cancel
a submitted enrollment or detach its teardown. Forgetting blocks workspace
access, stops and joins the old connection supervisor, then clears the
saved peer. Revoke separately on the old compute PC. A failed supervisor
cleanup disables further pairing in the running process; inspect local
work before restarting. Host revocation invalidates the device and signals
the link to close; already applied operations are not rolled back.

These are local browser interfaces, not native packaged windows. Startup uses the dedicated launchers described below. Native packaging is described below; legacy SSH removal remains pending.
Terminal pairing commands remain supported for offline administration.

## Simple startup for Windows compute and macOS/Linux client

The remote-access refactor supersedes the older mode-switching and separate
owner-port implementation notes elsewhere in this migration history.

On the Windows PC, run `Build-Lyra-Compute-Win.cmd`, then open `target/windows-compute/Lyra Compute.lnk`. In the local dashboard
open Devices and enable remote access with an explicit private IPv4 address
(or loopback for testing). The default RPC port is 8789; the ordinary owner
dashboard and local MCP remain on their existing loopback port (default 8787).
No process or model engine is restarted by this setting.
The launcher does not install firewall rules, VPN settings, SSH keys,
or system-wide permission changes.

Compute now provides inference only; all Pi setup happens on Client.
Install the official package from Client's System → Pi Runtime panel using
a trusted installed Node.js/npm distribution. On Windows the installer
prepares a fresh portable runtime generation and grants AppContainer
read/execute only on that tree. It requires the protected CLI and extension
readiness checks to succeed before changing selection. No old Compute
runtime migration or raw Pi fallback is performed.

On macOS, build with `bash Build-Lyra-Client-App-macOS.sh` and open the resulting app. On Windows, build with `Build-Lyra-Client-Win.cmd` and open the generated shortcut. For Linux or CLI development, prepare the UI with `npm --prefix frontend run prepare:ui`, then run `cargo run --locked -p lyra-client -- serve`.
Both launch the separate binary with its loopback UI/MCP, optionally
accepting `--port <port>`. The development launchers use Cargo's
normal incremental run/build behavior and keep the interactive console
open. Open the private owner URLs shown in those consoles and pair
from the UI once. Subsequent startups reuse the saved pairing and
projects. Both sides currently need matching builds. A changed PC IP can be
entered in the client's local owner UI without re-pairing.
The existing ordinary Lyra launcher and legacy SSH setup are unchanged.

## Multiple clients on one Compute

The Compute owner can enroll up to eight clients individually using the existing one-time pairing code. Existing single-client credentials are preserved by the host store. Each device has one live epoch, independent engine-control permissions and its own read-only mirror. The owner selects the client in Projects or from its device card. All connected clients share the same physical inference admission gate; a parallel connection does not imply parallel model execution. Revoking one client closes only that device's link; a credential-store failure blocks admission for safety. Network dashboard sharing is a host-wide owner setting.

## Live compute resources on Lyra Client

The authenticated compute host publishes a read-only status snapshot during
the admitted project epoch, approximately every six seconds (slower when
probes are slow). It uses the existing shared hardware/Ollama telemetry
cache and the existing RustingStrata catalog/residency queries. No model
loads, benchmark runs or inference calls are initiated by the publisher.
The client UI's normal local status polling reads the latest received
snapshot, not an additional network request.

The explicit export includes CPU utilization, physical RAM, GPU utilization,
temperature and VRAM where the existing probes provide them, active Lyra
executions, live Ollama and RustingStrata catalogs and resident-model
information. Provider catalog availability is distinct from confirmed
engine shutdown. Unknown metrics and catalogs are not represented as zero
or empty. Catalogs are capped at 128 display names per provider (and 32
Ollama resident rows); names may be truncated for display, not for MCP
model selection. No process list, GPU UUID, credentials, raw task state
or local project paths are exported. No new control tool, port or HTTP
route is exposed on the compute network.

Status frames are one-way (compute to client only), bounded to 128 KiB,
coalesced into a single latest pending frame, and lower priority than
RPC requests/replies. They do not occupy RPC call slots or require
acknowledgements. A skipped/oversized sample is not a task failure.
The latest received snapshot is kept only in the current connection
epoch, with a 20-second local monotonic receipt-age limit; stale or
disconnected status is hidden. This is diagnostic information, not a
resource admission guarantee or exact per-process accounting. Sampling
does impose the existing telemetry probe overhead while paired, even
if the browser is closed.

Both binaries must be updated together because older links do not
recognize the status message. Provider start/stop is not part of this read-only export. The separate
owner-authorized workflow below handles those operations. Actual Windows GPU probes,
provider behavior and two-device UI rendering remain to be verified.

## Owner-authorized engine lifecycle control

In the compute PC's local owner dashboard, enable **Управление движками**
for the currently paired device. The permission is disabled by default,
scoped to the current enrollment, and kept only for this host process.
Revoking pairing or restarting the host clears the permission. Disabling
it prevents further admitted actions but does not roll back an operation
that has already been accepted.

The laptop owner UI can then request Start/Stop for Ollama or RustingStrata.
The typed request accepts only these two providers and two actions; there
is no remote executable, argument list, environment, filesystem path or
shell command. The local MCP credential cannot invoke the owner UI route,
and the existing Compute-only MCP allowlist is unchanged. The host checks
the grant and current device identity itself and uses the same context
admission lock as delegation. Active Lyra work, benchmarks, concurrent
admission and closed epochs prevent new engine actions. A queued task
that has not begun may still be admitted later under normal queue rules.

Starting uses the installed local Ollama executable or the PC's configured
RustingStrata installation. No model or software download is initiated.
A successful start response means the launch request was handled, not
that the API is ready: use the live catalog/status to establish readiness.
Stopping is limited to children owned by this Lyra instance, using its
existing managed process tree; an independently started Ollama cannot be
stopped by the laptop. The process-exit check is for the managed child,
not a guarantee that every external application or driver has released
resources. Direct external inference clients are not coordinated by the
Lyra admission lock.

The client UI shows process ownership separately from catalog availability.
Actions are disabled when telemetry is absent or stale, permission is
absent, or Lyra reports busy. These UI checks are advisory; the compute
host independently enforces the actual admission and permission. Browser
request cancellation does not cancel a submitted RPC waiter. There is
no automatic retry, and on uncertain outcomes inspect status before
another operation. Engine errors stay detailed in the local compute log;
the laptop receives bounded operation messages, not local log paths.

Both devices need matching builds. Managed engines belong to the outer
compute host process, not the current connection epoch (see below).
Existing startup options and ordinary/SSH modes remain supported.
Runtime and process-exit behavior on actual hosts remain unverified.

## Host-owned provider lifetime

The paired compute host constructs its Ollama Service and RustingStrata
Models once, before accepting clients. Each admitted App gets shared
references to those services; all task snapshots, project catalogs,
workspace admission, inference brokers, queues and other epoch-local
state are constructed separately. No old task authority is transferred
to the new App. The existing per-epoch shutdown guard still closes its
snapshot, and the host still drains the old App before admitting the next
connection. An uncertain cleanup terminates supervision.

A normal disconnect, project permission change or pairing revocation
does not by itself stop the managed provider processes. The outer host
shutdown guard stops them when the compute service exits, including fatal
cleanup failure. An explicit authorized Stop still terminates the owned
provider. The optional local --paired-start-rustingstrata flag now starts
the engine once at host startup; it does not undo a later owner stop at
every reconnect. A blocking paired RustingStrata start rechecks epoch
authorization inside the provider lock used by host shutdown.

Loaded models can consequently remain resident during a brief network
interruption, subject to normal provider keep-alive/eviction and actual
engine health. There is no new pinning policy, no guarantee of VRAM
residency or task continuation, and no new permission to use another
device's project catalog. Revocation still ends active workspace access.
If the owner wants the engines stopped as well, stop them explicitly
before revoking or exit Lyra Compute. The model services are intentionally
host-global; a newly paired device does not get a fresh inference process
or automatic access to the previous device's Lyra history.

A fresh epoch re-samples resources and the catalog; it does not reuse
stale UI metrics. No wire protocol change is required for this lifetime
refactor. Ordinary and legacy SSH startup retain their existing shutdown
behavior. Actual reconnect, GPU residency and process cleanup on Windows
need manual verification.

## Changing the compute address without re-pairing

If the compute PC receives a new LAN IP, restart its paired listener
on the new address (the Windows launcher selects the current physical
LAN address). Read the current address from the local compute dashboard.
On the laptop, choose **Изменить адрес**, enter the new private IPv4
address and port, and confirm the reconnect.

The client owner actor stops and joins the old connection supervisor
before opening another. It authenticates to the new endpoint using the
exact original pinned TLS certificate and the existing device token.
Only after successful authentication does it atomically update the
endpoint field in the private credential record and hand the connected
link to the new supervisor. No certificate, token, project IDs or
workspace authorization are replaced. There is no trust-on-first-use,
DNS discovery, subnet scan, or automatic acceptance of a changed
certificate. Local MCP cannot invoke this action.

Failed authentication restores the old saved endpoint and its
supervisor. Up to three bounded authentication attempts allow the old
host epoch to finish teardown. They are new connections, not retried
file or model operations. Failed cleanup or uncertain credential
persistence stops further pairing actions until the owner inspects
the local state and restarts. A successful TLS check is not yet a
successful project-manifest acknowledgement; the normal readiness
indicator remains authoritative.

The new address is saved across restarts. A genuinely different PC
or regenerated host certificate still requires explicit re-pairing.
This change does not add automatic discovery or live host rebinding
when an interface's address changes. Both devices must be reachable
on the chosen LAN; existing firewall and VPN configuration is unchanged.

## Standalone macOS application

The native macOS window is a small AppKit/WKWebView wrapper around the
existing Rust client, not a second implementation of pairing, MCP,
authorization or the project UI. It requires macOS 13 or later, Rust
and the Apple command-line developer tools to build locally. Build
on the Mac using:

```sh
bash Build-Lyra-Client-App-macOS.sh
open "target/macos-client/Lyra Client.app"
```

The script builds for the Mac's current architecture, embeds the
`lyra-client` executable inside the app, compiles the small Swift
wrapper, and signs the bundle locally. Quit the old app before rebuilding.
Open the app from Finder inside the generated portable folder, or move the entire folder (including its hidden marker) into a writable owner-controlled location. Moving only the app is not supported. Cargo and a terminal are not needed to run the built bundle. CLI development remains supported through Cargo.
Only one instance may own the client data and loopback port (8787).
The current native launcher does not expose a configurable port.

The wrapper launches its bundled child directly, using inherited
stdin/stdout pipes rather than shell commands or a secret in launch
arguments. A single readiness line contains the private owner URL;
the wrapper validates the expected loopback endpoint and token shape,
does not log the URL, and uses a nonpersistent WKWebView data store.
Main-frame navigation is restricted to that local UI. Existing HTTP
owner-token, Host/Origin and MCP credential checks remain in Rust.
No JavaScript-to-native command bridge is installed. The native
Projects menu (Cmd+Shift+O) opens a directory picker; it fills the
existing project form without granting any access. The owner still
adds the directory through the normal guarded registry. JavaScript
confirmation dialogs remain explicit native confirmation sheets.

Closing the last window keeps the local MCP and connection supervisor
running. Open the window again through the macOS status menu or Dock.
Choosing Quit closes the parent's pipe to ask the child to stop and join
its sessions; the app waits for child exit before normal termination. Parent death also closes
that pipe; the existing supervisor handles epoch cleanup. Forced OS
termination is not a guarantee of graceful cleanup. No separate login item, launch agent, auto-start, Pi installation or
model engine is introduced on the Mac. The already-running application
itself remains active after the window closes. The native wrapper does not retain child
stderr; use the existing CLI launcher for detailed diagnostics.

The default ad-hoc signature is intended for local development, not
notarized distribution or App Store submission. An installed signing
identity can be selected with `LYRA_CODESIGN_IDENTITY`; notarization
is not part of this script. If macOS requests local network access,
allow it for the client; the app does not bypass OS privacy policy.
No Apple App Sandbox entitlement is added; existing guarded workspace
operations and optional native command confinement remain unchanged.
The window and bundle require actual Mac validation before release.

## Legacy SSH isolation and migration cleanup

The ordinary dashboard now presents the paired client as the normal remote
setup and groups the old device configuration under a collapsed SSH
compatibility section. Active or unconfirmed legacy access (including
a failed status check) expands that section so the owner can still revoke
access. Pending command approvals remain outside the collapsed section.
No saved configuration, key, credential or task history is deleted.

Internally, the workspace policy has been moved out of the legacy device
setup module. Both transports still use the same guarded workspace engine.
A logical compute-side session now owns exactly one transport variant:
the authenticated paired handle or a legacy SSH child and its stream.
There are no dummy asynchronous streams in the paired variant. Reply
validation, request sequence IDs and uncertain-outcome poisoning remain
common. The separate SSH adapter retains its existing process flags and
framing/deadlines; it can be removed after the paired flow is verified.

Before permanent SSH removal, manually exercise both devices: initial
pairing, project registration, actual Work/Review, command approval and
revocation, connection loss/reconnect, provider lifecycle, address update,
and Mac app shutdown. Verify that local ordinary mode still starts and
that compute cannot access desktop files or shell. Keep existing SSH
profiles as a rollback option until those checks pass. Existing key
revocation must remain possible; merely deleting Lyra code would not
remove keys from OpenSSH authorized_keys or disconnect existing tunnels.
No automatic migration or OS-level SSH configuration changes are made.

## Paired client audit: recovery and resource bounds

An enabled project whose directory is missing, replaced, or whose native
sandbox policy cannot validate is omitted from the initial advertised
manifest. The owner UI still starts and displays its local error. Restore
the original directory and explicitly check/enable it from the UI; a
different directory identity cannot inherit the saved project. A disabled
project remains a tombstone. An unavailable project is not automatically
granted access by registering another project. Live additions preserve
the pinned identities of surviving roots. Disabling a project rotates the
access generation even if unrelated roots have disappeared; those invalid
roots are also excluded. A damaged registry document itself still fails
closed rather than silently discarding bindings. Live root replacement
is refused by the existing guarded filesystem checks.

Both legacy and paired workspace validation now exclude the standalone
client's private data path, including a resolved existing ancestor when
the directory has not yet been created. The path is derived by the same
function as client startup. No credentials or settings are moved.

The paired workspace loop captures its optional admission generation in
one read, and uses a periodic prioritized revocation check rather than a
sleep recreated by incoming traffic. The compute loop reaps completed
RPC tasks before accepting more requests, avoiding accumulation of
finished JoinSet entries under sustained traffic. No protocol or credential
format changes. These fixes have been statically reviewed; no local build
or device-level execution was performed.

## Paired client audit: MCP availability and RPC admission

The local MCP server now answers initialize, ping, tools/list and static
resource discovery/read locally, even before the compute PC is available.
It uses the same protocol version list, tool definitions, compute-only
allowlist and orchestrator resource as the compute dispatcher, plus the
local register_project tool. Actual delegated operations still require a
ready compute epoch and server-side authorization. Local ping means the
client is running, not that the PC is ready; inspect and the owner status
screen establish compute readiness. Both binaries should use matching
builds. Valid JSON-RPC notifications retain the existing ignore/HTTP 202
behavior without consuming a network request.

The four outbound client RPC slots now permit at most three ordinary
calls and one project manifest update. Two local long-running waits
(run_pi, enqueue_and_wait, await_project_tasks and legacy nonzero
get_project_tasks waits) may be active at a time, leaving ordinary
capacity for a status/cancel call when not otherwise occupied. This
is backpressure, not a scheduler or guarantee of immediate cancellation.
Saturated local requests return HTTP 429 before submission.

Dropping a local MCP HTTP request no longer drops the underlying submitted
RPC waiter. The bounded waiter drains the reply or ends with the original
deadline/epoch closure; it never replays the operation. Explicit task
cancellation remains a separate tool. A disconnected HTTP caller does
not imply that its task stopped. A genuine uncertain link failure or
RPC timeout still closes the epoch as before. No wire-format changes.

The paired Ollama startup path also rechecks the owner grant, link and
closed task state after acquiring the provider lock and just before
spawning a managed process. An already admitted operation can still
finish; revocation is not rollback. Ordinary startup continues using the
same launcher with its existing local policy.

## Paired client audit: credential and owner-state recovery

When the saved peer record cannot be read, the client can still start
its local owner UI and MCP discovery, provided the private store lock,
local MCP token and project registry themselves are usable. No supervisor
is started with invalid credentials. The UI distinguishes this from a
normal unpaired device and offers an explicit local pairing reset.
Forget writes an empty peer record only through the existing checked
private store, without deleting the project registry or local MCP token.
The owner must also revoke the old pairing on the compute PC. An unsafe
path, damaged directory permissions or failed persistence still requires
local repair; the client never bypasses the store validation.

Workspace access changes now use the same serialized owner actor as
pair, forget and endpoint changes. Enabling requires a saved peer and
a running supervisor. Changing the gate closes the current epoch;
failed gate writes stop supervision. A corrupt gate or unavailable
command approval list no longer hides the rest of the owner status.
The UI exposes explicit blocking to repair a malformed gate. If
supervision already failed, blocking remains possible but the owner
must inspect local work and restart before reconnecting. An in-progress
pairing or address change can delay a queued access action; the bounded
actor rejects further submissions when full.

If reading the saved peer fails after an owner operation, an active
supervisor is stopped and access is blocked on a best-effort basis.
A failed enrollment write is not treated as a successful connection,
even when the record is subsequently readable. No credentials are
silently regenerated, no TLS validation is relaxed, and no new peer
is authorized by a recovery operation. The host credential store,
MCP token storage and registry document still fail closed at startup
when their own data is corrupt. No storage format changes.

## Paired client audit: native sandbox boundary

Native remote checks and legacy sandboxed builds read the project through
the OS sandbox, not through individual guarded file RPCs. After the
owner approves a command, the Node engine now inspects the pinned tree
before launching the command. The inspection rejects existing hardlinked
regular files, special files, filesystem crossings and nested Linux bind
mounts. It checks directory identity against the pinned root, does not
traverse symlinks, and checks cancellation during the walk. The existing
Seatbelt/Bubblewrap policy still governs resolved symlink targets, network
access, scratch space and permitted writes. There is no unrestricted
fallback or new Windows remote command backend.

The conservative preflight inspects at most 100,000 directory entries
per command. Large generated trees, repositories with hardlinked package
stores (for example some pnpm layouts), and projects containing sockets
or other special files may be refused. Individual guarded file operations
are unchanged. This check is not an atomic filesystem snapshot against
independent local writers, nor does it remove the sandbox's existing
trusted toolchain read permissions. It adds preparation overhead only
when a remote native command is actually approved; ordinary local native
checks do not use this new scan.

Protected Pi history import also opens the actual history entry with
no-follow flags (and nonblocking open on Unix), verifies that the
opened handle is a bounded regular file, and checks Unix inode identity
and link count in addition to the existing Windows handle validation.
The worker's stage is not a trusted source just because the worker
has stopped. Existing JSONL validation and history conflict checks
remain unchanged.

These are defense-in-depth changes, not a proof of complete OS
confinement. Native sandbox compatibility, process cleanup and actual
Windows AppContainer enforcement still need real-device verification.

## Shared owner UI

The compute and workspace owner pages reuse the same local-only asset
handlers, token-fragment handling, authenticated HTTP helper and
single-flight status polling. The owner token remains separate from MCP
credentials and browser storage is scoped to the respective loopback
origin. No new network listener or authority is introduced.

An explicit status refresh following an owner action queues a follow-up
if an earlier poll is still active; periodic polling does not accumulate
requests. Unchanged project and approval lists retain their DOM nodes.
If polling fails, stale project/command controls and compute permission
indicators are cleared or disabled until a fresh status arrives.
Polling remains every two seconds; this is a UI cleanup, not a change
to the remote link or task cancellation semantics.

## macOS distribution and updates

The menu-bar item restores the existing window; closing it keeps local MCP
and the compute connection alive. Quit / Cmd+Q stops both. No login item,
LaunchAgent or automatic startup is installed.

Quit the running client and build on the Mac (the script pulls the current Git branch before building, but does not open the app):

```sh
bash Build-Lyra-Client-App-macOS.sh
```

The generated `target/macos-client` is the installation unit. It contains `Lyra Client.app`, a private marker, `data/`, `runtime/`, `cache/` and reusable `rust/` build artifacts (created as needed). The app remains signed; builds and updates replace only its bundle. Close Client and remove the entire folder to remove its app-owned data, including abandoned run stages. Registered external projects, system logs, global development tool caches and old Application Support files are not removed. The root must belong to the owner and be private (0700). The first portable build must be performed manually. Local builds are ad-hoc signed by default. Subsequent builds reuse Cargo and frontend caches.

### Updates from GitHub main (like Windows)

The Mac client checks the same repository and branch as the Windows
archive updater: `nevrozza/lyra-ai` / `main`. The app records its source
commit when built from a clean Git checkout or the updater's exact
commit archive. An unknown revision (e.g. a manually downloaded archive
or modified working copy) is treated as eligible for an update.

Once per launch, before starting the local MCP server, the client queries
the uncached GitHub main reference. If that request fails, it tries a
bounded public HTTPS Git reference lookup (no credentials).
If the SHA differs, the exact source archive is automatically downloaded,
built and installed before starting the client. The build runs locally in
a separate private staging directory next to the installed application.
Failed checks or builds fall back to the installed version, with diagnostics
in the system log and, for failed builds, the staging build.log.
There is no periodic background update check, including while the window
is closed. Check for Updates in the menu bar or application menu runs a
manual check and offers to build the update while the existing client runs. Rust/Cargo and Apple
developer tools must remain installed on the Mac. The installation
directory must be writable by the current user; updating from a read-only location is not supported. No administrator escalation is attempted.

A successful startup build is installed and the new application is opened
automatically, without starting the old Rust child. For a manually requested
update, confirm Install and Restart after a successful build. The wrapper
requests graceful shutdown of the Rust child and only replaces the
bundle after a clean exit. The old bundle is kept only temporarily
while replacing the app. A failed replacement attempt restores it
where possible; if restoration itself fails, the recovery copy is
left in staging and its path is shown to the owner. After successful
replacement, the entire current staging directory (including the old
bundle) is removed. No version history is maintained. If the new app
fails to launch, reopen it manually or rebuild and reinstall it.
Failed builds leave the installed bundle untouched and retain only
their diagnostic build.log under normal cleanup. For manual updates the failure dialog shows
the exit status and a short log tail, with a button to open the full log. Existing staging
directories from older versions are not swept automatically. If
cleanup fails, the installed app is still usable and the remaining
directory can be removed manually. Normal Quit is temporarily refused
while the source build is running. No background installer or login
item is added.

This is a source-based development update channel, not signed binary
release distribution. It trusts the fixed GitHub repository's main
branch, HTTPS and the normal build dependency supply chain, like the
Windows archive path. It does not independently verify commit signatures.
Launching the installed client authorizes the startup source update, like
Windows. Manual updates during a running session require explicit owner
confirmation before building and restarting.
It uses local ad-hoc signing for automatic builds; replacing a Developer
ID-signed build this way may change macOS privacy permission attribution.
No Apple Developer account, Sparkle, release feed, published binaries,
separate update server or CI workflow is required. Automatic updates
preserve project/credential data outside the bundle. Update the compute
PC to a compatible revision separately. No update action is exposed
through MCP or the remote link.

## Retirement of the legacy SSH architecture

The old Compute-only HTTP server on 8788, SSH tunnel supervisor, Node
stdio entry points, guided SSH key enrollment, legacy project negotiation
and Windows tray mode switching have been removed. Ordinary local Lyra
continues to use its existing dashboard, MCP and optional read-only LAN
telemetry. Port 8788 remains reserved so stale old Codex configurations
cannot accidentally reach the ordinary MCP. All remote work now uses the
paired listener and the authenticated laptop client.

Protected Pi runtime provisioning remains available in System, with
installation/selection of a managed generation and explicit removal of
unused generations. The selected runtime cannot be removed. The paired
host still refuses to start without a valid protected runtime.

Migration is intentionally not an automatic deletion of user data:

- Stop older Lyra/SSH sessions and revoke Lyra-specific public keys on the
  workspace device. Consult the old pairing records for current and rotated
  keys; remove only those entries. Close existing authenticated tunnels.
  The update does not edit authorized_keys, sshd_config or other OS settings.
- Replace old Codex MCP configuration with the local Lyra Client settings.
  Old compute bearer tokens are not accepted by the new transport.
- If the old Windows Compute-only sign-in entry is configured, remove it
  using the local Windows startup settings or its exact registry entry.
  Retired -AtLogon invocations exit without starting an ordinary server.
  A saved compute startup mode is refused rather than silently downgraded.
  To explicitly restore ordinary dashboard startup, set the old
  HKCU\Software\LyraAI\Launcher Mode value to dashboard.
- Existing legacy catalogs and profiles remain on disk. They are never
  adopted by the new client/device catalog. Register the actual project
  directories in Lyra Client and retain historical files separately.

Actual paired startup, native checks and both platform launchers still
need manual end-to-end verification.

### Post-retirement cleanup

The wire project record is also the durable remote root record; its JSON
format and immutable numeric project mapping are unchanged. Empty manifests
are valid while workspace access is blocked. The client uses the same bounded
workspace frame encoder as the compute session. The in-memory workspace
policy contains only the pinned root path and native-check permission.
Native commands are read-only and require one-shot local approval;
old persistent build-output policies are not imported. The protected
compute worker and ordinary local command policies remain separate.

### Remote native workspace audit follow-up

The existing pinned-root native preflight runs after one-shot owner
approval, rejects observed hardlinked files, special files, filesystem
crossings and nested Linux mounts, and does not traverse symlinks.
It inspects at most 100,000 entries with a cooperative 15-second
deadline and periodic cancellation checks. A blocked filesystem syscall
can exceed that deadline. Large or hardlink-based dependency trees may
therefore refuse remote native checks. No unrestricted fallback is
available; Windows remote access remains file-only. This is a preflight,
not an atomic snapshot against an independent local writer. Existing OS
sandbox system-dependency allowances are unchanged.

Workspace registration and session admission exclude the configured
and resolved existing prefixes of private Lyra data and the existing
owner credential directories, including nonempty CODEX_HOME and
PI_CODING_AGENT_DIR overrides. Relative overrides resolve against the
local process working directory. Unresolvable existing aliases fail
closed, and validation does not create private directories. Ordinary
local writable-output inspection also rechecks observed directory
identity type and Linux mounts; its existing protected-metadata and
symlink restrictions are retained. Actual OS-level behavior still
requires manual verification.

## Windows launcher: Local / paired Compute

Build-Lyra-Compute-Win.cmd now manages both modes with the same tray, build and
child-process supervisor. Choose Switch to Lyra Compute in the tray,
explicitly select a currently assigned private IPv4 address (or loopback
for testing), and optionally enable configured RustingStrata startup.
RPC uses 8789 and the owner UI uses loopback 8790. The tray persists the
selected mode and address for subsequent startup and source updates.
The legacy SSH registry mode is not interpreted as paired Compute.
The dedicated Compute CMD and PowerShell launchers are removed.
Advanced interactive administration remains available through the
explicit Cargo commands above.

Mode changes require local confirmation that active work can be
interrupted. The old child is requested to stop via a local marker,
its job is closed and its exit verified before starting the new mode.
A failed new startup remains stopped with the tray available for
reconfiguration; no automatic unrestricted fallback is allowed.
Missing protected Pi requires one-shot owner installation approval.
A saved address that is no longer assigned must be reconfigured.
The Compute owner URL is delivered via the private per-child readiness
marker, consumed by the tray and not written to startup logs.
No MCP, paired RPC or HTTP mode-switch endpoint is introduced. Model
and engine data paths are unchanged. The Mac client remains separate.
Manual Windows verification of mode switching, nested AppContainer
jobs, provisioning, owner UI and update/restart is still required.

### Shared owner dashboard

Compute and Local use the same dashboard assets and model/settings API.
In Compute, a separate **Devices** panel holds pairing, the listener
address, client status, permission to control engines, and a temporary
client execution pause. The Projects header selects the device. While
the client is active, the local catalog can be previewed; choose **Work
on this PC** to pause client execution and switch to local projects
without restarting the host or deleting pairing. Reenable the client to
allow a new authenticated epoch. Active work prevents this transition.
The client may reconnect with backoff.

Only one execution App owns the engine, shared settings and queue at a
time. Before a remote epoch starts, the local App closes admission and
drains its references. The authenticated remote epoch owns its own
project catalog and never receives the local dashboard routes or local
project identifiers through TLS/MCP. On disconnect, the local App is
rebuilt from disk after remote cleanup. Queued local work can resume.
Two independent queues never run concurrently. A failed drain stops
the host rather than opening a second execution scope.

The Compute dashboard uses its existing loopback owner bearer secret
in Authorization headers, not cookies or query parameters. Every
dashboard API request carries a separate per-scope epoch; stale
browser tabs cannot submit old project IDs to a new scope. Remote
project creation and folder changes remain client-owned, and remote
native commands still use the protected Node path. Runtime installation
and deletion remain in Local mode because the running host has pinned
its protected runtime. Local Codex HTTP MCP remains available in Local
mode; the paired laptop uses its own MCP as before.

This change does not yet support simultaneous local and remote execution,
multiple paired clients, or enabling/disabling the listener without a
host restart. Manual UI, Windows isolation and reconnect verification
are required.

### Owner-local launcher settings and optional network dashboard

The Windows tray and the local web UI share the existing launcher registry
and a private per-child signaling directory. The Devices panel controls
Compute mode, the selected private address, and configured RustingStrata
startup. The Application panel requests restart, update, logs or quit.
Every browser-initiated launcher action requires native Windows confirmation.
The Rust routes require a real loopback peer and local Host/Origin checks;
Compute additionally requires its existing owner bearer. Requests are
fixed typed actions, not executable paths or shell commands. They are never
mounted on paired MCP/TLS or the network dashboard.

The old unauthenticated LAN telemetry launcher preference is ignored;
the legacy --lan-ip CLI is rejected. Local HTTP now binds only loopback.

While Compute is running, the owner can explicitly enable a separate
HTTPS network viewer on the chosen private IPv4 address, port 8791.
It starts disabled on every host launch. A new self-signed IP certificate
and independent random bearer are generated on each enable. Transfer the
public certificate and private fragment link securely, verify the SHA-256
fingerprint out of band and trust that certificate on the viewing device
before using the link. Never accept an unverified certificate. Disabling
the viewer revokes the token and closes its listener and connections.
No changes to firewall or VPN settings are made.

The first network viewer exposes only hardware summary, active work count,
model names (RustingStrata cached) and authorized client project names.
It has no mutation API, local PC projects, history, file paths, terminal,
engine management, pairing or launcher operations. It is not the full
owner dashboard. Full remote project interaction and enabling Compute
itself without host restart require further work. Manual Windows/browser
verification, including certificate trust and port conflicts, is required.

### Permanent local server and optional remote access (current design)

The local dashboard and MCP are always available. The Devices panel controls
an independent authenticated listener; its setting is saved in `remote-access.json`.
Connection and disconnection never switch the local project catalog. The optional
client project view is explicitly selected and tied to the current connection epoch.
Provider services, model settings and admission are shared, while project stores,
workspace permissions and task snapshots remain distinct. Conflicting work across
scopes uses one host-global FIFO for eligible local and client submissions, including
direct chats. Persisted jobs retain their admission order after restart/reconnect;
retries and new workflow steps join the tail. The protected remote execution scope
remains serial, and only one remote client is supported. Disabling access cancels/drains remote work and closes the optional
network viewer without stopping the local engines. Runtime isolation and all
lifecycle behavior still require real-device verification.


## Current short-code pairing and network viewer

This section supersedes the older JSON-bundle and separate HTTPS viewer procedures above for the normal owner dashboards. Existing saved device credentials, certificate pins and per-enrollment catalogs are unchanged.

1. On the PC, enable remote access, then create a code in Devices. The code has six symbols (XXX-XXX), expires after five minutes, and allows at most five enrollment attempts. Creating a replacement invalidates the preceding offer; cancelling the code does not revoke a successfully enrolled device.
2. In Lyra Client, enter the PC's private IPv4 address and port (default 8789). Check the connection, then enter the code. Discovery returns only an untrusted public certificate candidate and cannot generate a code. SPAKE2 with directional HMAC confirmation bound to the TLS exporter authenticates the channel before any permanent device credential is sent or saved. The existing pinned TLS reconnect protocol remains unchanged.
3. Explicitly grant workspace access in Lyra Client. The pairing code never grants filesystem access by itself.
4. Optionally enable Network dashboard on the PC and open the viewer from the authenticated local Lyra Client UI. The viewer reads the existing bounded status stream, requires a live ready link and fresh host-authorized telemetry, and exports only resource information and approved client project names. It does not open port 8791 or require browser certificate installation, an IP allowlist or a separate access link. The toggle is reflected on the next telemetry update; disconnected/expired status is rejected.

The SPAKE2 crate is not independently audited according to its documentation. Review the integration and run cross-platform pairing, revocation, reconnect, code expiry and invalid-code tests before releasing. The dependency lock was updated using crates.io index metadata, not generated by a local Cargo invocation.

## External API catalog (Client only)

The owner can add an OpenAI-compatible Base URL and an optional bearer API
key under External APIs in the Client. Connections have stable api: IDs;
model IDs are scoped to a connection, not globally interchangeable.
Explicit model discovery calls GET <base>/models on the Client, validates a
bounded JSON data array, and keeps the catalog in memory until restart or
refresh. HTTPS uses the OS trust store; plain HTTP is restricted to literal
loopback IPs. Redirects and ambient proxies are disabled. The API key is
stored in the independent private credential store (DPAPI on Windows,
owner-only permissions on Unix), never returned by owner status or MCP.
This is not a Keychain integration or an encrypted Unix credential file.

Connections are not project execution nodes. Explicit owner text chats
can send their own messages to the saved endpoint; no project contents,
workspace permissions, tool calls or queue submissions are sent to an API yet. Adding an API requires owner action, not an orchestrator
request. Open WebUI Tether authentication is a separate future adapter;
model discovery with a bearer key does not establish support for Tether,
streaming, reasoning, tool calling, model context or usage limits.

### External text chat

After discovery select an exact model in the connection and open Chat. The
Client sends POST <base>/chat/completions with stream:true, reads bounded
SSE events, and displays text, supported reasoning fields and usage if
returned by the provider. It does not request provider-specific usage or
thinking extensions yet. No automatic retry or non-streaming fallback.
Only normal completed turns are included in subsequent request history.
History is in memory, scoped to the connection/model; clear it before
switching models. Partial or stopped output remains visible. Cancellation
is cooperative: the UI shows stopping until the local network worker
exits (bounded read/overall timeout); remote billing or termination is
not guaranteed. No tools, project data, or MCP exposure. The provider
must support the standard streamed chat-completions shape.

### Native OpenAI Responses API

Choose OpenAI for the official https://api.openai.com/v1 endpoint (key required), or OpenAI-compatible for other servers. Existing profiles default to compatible; the Client never silently switches protocol. Native chat uses POST /responses, stream:true and store:false. Completed output items, including encrypted reasoning items, are retained in bounded Client memory and replayed in order for stateless continuation. Opaque items are excluded from UI serialization. Reasoning effort and summary requests are optional per turn; model-specific support is not inferred and rejected settings are not retried. Usage and summaries are displayed only when returned. Tool calls, project access and durable chat history are not enabled yet. No real OpenAI account was used in automated tests.

### External tool loop (internal)

The shared API driver accepts only a local, explicitly supplied Toolset. It builds protocol-specific schemas, reconstructs bounded complete calls from Chat Completions chunks or Responses terminal output, validates the entire round before executing anything, and returns results using the original call IDs. Responses reasoning and native output items are kept in order; compatible assistant/tool messages are preserved as well. Cancellation, malformed calls, unknown names, duplicate IDs, incomplete streams, and limits stop the loop; there is no automatic replay. Ordinary external chats still pass NoTools. No filesystem, shell, workspace grants or MCP tools are exposed by this change. A separate guarded project capability adapter and explicit owner grants must precede project execution.

### Explicit external project access

In Client Projects, enable a saved external API for the specific project after reviewing the data egress warning. Grants default to off, are separate from Compute grants, and are cleared on project disable or API removal. The global workspace gate must also be enabled. Choose that project and Review (read-only) or Work (guarded changes) in its external API chat; the conversation cannot change scope or model without clearing. Each turn holds an exclusive project lease and uses the same Node workspace operations as Compute. Review exposes ls/read; Work also exposes prepare_write/write/edit/mkdir. A mutation requires successful preflight in an earlier tool round, and the final mutation revalidates the file. No native commands, image reads or Git metadata access. Revocation invalidates captured admission, and the next request or tool operation is refused; bytes already sent cannot be recalled. Changes already made are not rolled back. The tool loop is bounded to 24 rounds and 96 calls per turn and existing input/output size budgets. External API chats are not yet durable queued assignments, so the orchestrator cannot dispatch them and direct chats are exclusive even if the project's parallel switch permits graphs.

### External APIs in the Client graph

The Client now advertises granted external API connections as api: execution targets alongside pc: Compute nodes. Discover models first; select only exact model IDs and the explicitly granted stable client_project_id. Use enqueue_client_tasks, real after dependencies and top-level parallel:true when the owner permits overlapping independent work. The same durable queue and workspace leases govern both kinds of workers. Each API connection admits one worker or chat at a time; direct project chats stay exclusive. API role review is read-only, implement/fix use guarded Work. The assignment ID is the local receipt (no numeric remote IDs). Workers must call finish_task in a separate final tool round; the receipt records successful mutation paths and the worker's summary, and completion still requires a normal terminal handoff with no unresolved guarded conflicts. Orchestrator verifies actual delivery; a worker's confirmation is not proof of tests. Native checks, context_tokens overrides, Auto and automatic follow_up are not available for API targets; represent review/fix as graph dependencies. If the Client restarts with a Running API assignment, it becomes Unknown and reserves the project/node. No automatic replay. Inspect files and close the uncertain assignment from the owner queue UI; that records failure and blocks dependants. A joined failed API worker can leave changes; no rollback. Revoked or removed targets and undiscovered models leave queued work waiting until restored or cancelled. A ready catalog is not proof that the provider will accept a generation.

### Open WebUI native session (Tether sign-in protocol)

Official contract: https://docs.openwebui.com/reference/tether-client-protocol/ and https://docs.openwebui.com/reference/api-endpoints/. This is a native authentication client, not the Tether filesystem/terminal relay. Enter the HTTPS origin (e.g. https://ai.aero.ru), start sign-in, open the generated browser link and approve the named Lyra Client session through the server's ordinary SSO. A transient listener binds to 127.0.0.1 on an ephemeral port, validates Host, one-time state and callback fields, and exchanges the code using PKCE S256. No cookies, passwords, browser storage or bypass of server policy. Server origin is fixed for the session; HTTP requests verify TLS using the existing native trust store and reject redirects. Session credentials live in a separate private credential store; never included in status/MCP. Refresh is explicit when probing/revoking, with the original refresh request ID persisted before rotation to recover a lost response. One native session at a time; sign out on server or explicitly forget local credentials (manual server revocation remains necessary). Check the model list through GET /api/v1/models. A successful login/list is not proof of permitted generation, streaming, client-side function calls or upstream passthrough. This stage does not advertise an executable node, attach project grants, relay local services, or send project data. Next: verify the deployed server's supported completion flow with an explicit text-only probe and then integrate renewable credentials into the existing API executor if permitted. No live university credentials used in CI.

### Open WebUI completion diagnostics

After native sign-in and model discovery, explicitly select a returned model ID and run either JSON or SSE diagnostics. Both send one stateless fixed LYRA_OK prompt through the documented POST /api/chat/completions route with max_tokens:128; no user prompt, file, project, chat/session IDs, features or tools. The session access token is refreshed if necessary using the existing durable refresh request ID. Both modes are separate explicit requests; no automatic retry, fallback or proxy/passthrough endpoints. Display partial text (bounded preview), terminal reason, reported token usage, received reasoning character count and elapsed wall time including authentication refresh; SSE additionally records first observed text delay. Unexpected text is distinguished from a protocol error or a truncated response. Stop is cooperative, not proof of provider-side cancellation or billing reversal. Each check may consume server quota. Observations are ephemeral, per selected model, and do not establish tool support or enable project grants. HTTP 401/403 or incompatible responses remain a visible blocker. Run both modes on the actual deployment before enabling native-session chat. Local mock tests exercise the precise request path, bearer header, payload and both response formats; no live account is used in CI.

### Open WebUI native text chat

After native sign-in and model discovery, open the text chat in the Open WebUI settings. Native sessions reuse the bounded Client conversation driver and API chat UI, with an independent owner-only route. Each turn refreshes the session if necessary and submits confirmed conversation history to the documented /api/chat/completions endpoint using SSE. Failed, cancelled and incomplete turns remain visible but are excluded from subsequent confirmed context. Identical request IDs are deduplicated; no automatic inference retry or alternate endpoint. One active native-session operation at a time; sign-out/forget clear its conversation. History is memory-only, model changes require clearing it, and stopping is cooperative rather than proof of remote cancellation. No project grants, tools, orchestrator scheduling, or API passthrough. Real deployment validation remains necessary; a mock server tests history, exact bearer-authenticated route, deduplication and account removal. Native text chat requires a compatible SSE response; JSON diagnostics alone do not establish this capability.

### Unified Nodes screen

Compute, OpenAI, OpenAI-compatible and native Open WebUI connections are presented as peer cards in one Nodes view, with one Add flow. Compute cards use a uniform slot endpoint including slot zero; engine operations and read-only viewer address the exact pinned node ID. API setup and chats are no longer duplicated in Projects. Global safety controls live in System, while actual project grants stay in project settings. Existing pairings and grants are preserved. This UI/transport cleanup intentionally retains slot-zero legacy project-chat routing and its inherited project permission behavior until an explicit, fail-closed migration to Client-owned conversations and per-node project grants. Native Open WebUI is still text-only, not a queued project executor. No node is silently substituted when an explicitly selected engine/viewer target is unavailable.

### Client-owned project conversations

The default Projects screen now reads the stable local registry, not a Compute session list. New Work conversations can be created and read offline, including for a disabled project or a temporarily missing disk. Chat IDs and request IDs are Client identities. An explicit node and exact advertised model are chosen for each message; no automatic replacement if that node disconnects. A turn and its serial durable queue assignment are written in one atomic queue-store transaction. This uses the existing guarded Work execution, permissions, FIFO, cancellation of queued work and unknown-result reconciliation. Confirmed compact handoffs from prior turns enter bounded recent context, and all saved turns remain available on Client after a restart. No unconfirmed work is automatically replayed; a duplicate request returns the original receipt. Selecting an external API explicitly confirms data transfer. The ordinary Open WebUI native session is not yet a project worker.

This first migration deliberately preserves the old Compute chat interface in a separate collapsed compatibility section, not as the default project catalog. Existing remote history is untouched and not yet copied locally. New chats currently use Work mode and terminal handoffs, not a streaming general-purpose Chat transport. The local queue store retains its existing 128-batch/32 MiB bounds and now allows up to 256 conversations and 64 turns each within those shared limits. The next steps are durable import of legacy chat history, independent text/streaming transport, and an explicit migration of first-slot inherited grants to pinned per-node grants. Do not remove the legacy compatibility path until history and recovery are preserved.

### Equal Compute project grants

Before starting any connection or accepting a pairing mutation, Client migrates the former slot-zero implicit authorization to the exact previously saved certificate-pinned identity in each existing enabled project. A durable registry marker makes this a one-time migration. Other explicit grants remain unchanged, disabled projects receive none, and no grant is inferred if the saved credentials cannot be read. Fresh pairings and new projects are inspection-only until the owner explicitly grants project work. Forgetting a node removes its grants; it never transfers them to a replacement. The global pause state is preserved and its controls are Client-wide, independent of pairing. All manifests, guarded workspace admissions, scheduler dispatches and picker options require the same exact per-project grant. Grant changes still rotate the shared workspace epoch, so active work can be interrupted on other nodes; unknown outcomes are not replayed. A failed gate write fails closed in the current process; repair the durable block before restarting. Old numeric chat/task routes are retained only for history/recovery compatibility and never bypass explicit grants. The migrated registry format is not readable by older Client builds. Compact sidebar monitoring is removed; CPU, RAM, GPU, VRAM and loaded-model state remain in each expanded Compute card.

### Client-native hub (no legacy remote chat mode)

Client is the project, chat, queue and grant authority. The old remote Compute chat panel, paired chat wire operation, default-node HTTP routes, remote catalog merging and automatic legacy policy import have been removed. The standalone Compute dashboard and its local workflows remain supported. All eight Compute slots use identical supervisors; slot numbers are storage positions, not execution authority. Existing explicit grants and credential storage names remain intact. Pairing and forgetting from the CLI now require an explicit slot (0–7); the Nodes screen chooses a free slot when enrolling. The owner UI uses exact pinned node IDs for engine/viewer operations.

The local MCP project catalog is generated solely from the Client registry and eligible node IDs, including when every node is offline. `register_project` returns stable `client_project_id`; new work must be submitted via `enqueue_client_tasks`. Inspection requires explicit `node_id`; Compute task recovery requires both `node_id` and `client_project_id`, with numeric task IDs scoped to the original node. Numeric host project IDs are translated only internally. Removed host submission tools are neither advertised nor accepted through the Client MCP endpoint. Reconciliation and unknown-outcome protections remain. The owner can still run standalone Compute separately. No historical chat import is performed, and old host session files are not deleted.

Update both Client and Compute; old paired owner-chat clients are no longer supported. This change is architectural cleanup, not streaming chat implementation. New Client Work chats still use durable queue handoffs; ordinary streaming conversations and native WebUI project execution are subsequent work.

### Client project Chat and Work modes

Projects have a common local conversation catalog. Choose Chat for text-only conversations or Work for queued guarded assignments when creating a conversation. Both can be created and read offline. Chat currently supports explicitly authorized OpenAI Responses and OpenAI-compatible API nodes; Compute and native Open WebUI project Chat adapters are subsequent work. An API project grant and the Client safety gate are required. No file reads, project paths, native tools, or Work capabilities are automatically transmitted. The owner confirms each external submission. The selected exact connection/model may change between turns; only recent confirmed user/assistant text pairs enter the next request (bounded to 128 KiB serialized context), not provider-specific opaque items, reasoning, failed or interrupted turns.

The text store is independent of the Work queue (32 MiB total, 256 chats, 64 turns each within that bound). Each generation records its running receipt before the network request, updates bounded live snapshots, and atomically saves the terminal output, reasoning and usage. The UI refreshes snapshots every 500 ms during generation. A stopped or interrupted turn is not automatically replayed; a restart marks durable running receipts interrupted (latest unsaved live partial text may be lost). Exact duplicate request IDs return their original receipt; mismatched payloads are rejected. Cancellation is cooperative and holds the shared API reservation until the request actually terminates. The same API cannot run a Work assignment or node chat simultaneously. Provider terminal finish reason is required; a bare DONE marker is not a successful response. Chat uses no tool loop and does not change the Work scheduler or grant policy.

### Compute as a stateless Chat adapter

The Client-owned Chat store now accepts both paired Compute and API identities. The same UI and history support switching between Ollama, RustingStrata and external API models. Compute advertises a text-stream capability; its authenticated link accepts a bounded text-only alternating user/assistant history, exact model, local project identity and unique stream ID. No remote session, project file path, Pi process, workspace tool or arbitrary HTTP proxy is created. Compute resolves the model against its actual catalog, uses its existing direct FIFO admission, context selection, configured thinking and model preparation, and passes the request through the existing protected loopback inference broker. The Client reuses its strict SSE decoder and persists the terminal visible text/reasoning/usage. Native Open WebUI is not yet a project Chat adapter.

One active stream per Compute link, with bounded chunks and explicit stop/poll. The host retains its resource reservation until the underlying blocking broker worker exits; the Client waits for a terminal cleanup receipt even if the SSE completion marker arrives earlier. Connection loss or revocation terminates the original stream; no generation is replayed on another epoch. Work submissions retain the existing durable scheduler and host-side FIFO. The Client avoids dispatching new Work to a Compute with active text generation, and refuses new Chat while that node has pending Work assignments. The local Chat store is unchanged in capacity; the existing 300-second generation deadline and cooperative cancellation apply, with cleanup allowed additional time for upstream I/O. Both applications must be updated. This transport has automated link/decoder tests but needs real-engine verification for model-specific streaming behavior.

### Native Open WebUI project Chat

The existing browser/SSO/PKCE native session is now an equal text Chat adapter alongside Compute and API nodes. Sign in, discover models, then explicitly enable Open WebUI · Chat in the project's node permissions. Its public node identity is a hash of the HTTPS origin and the native session UUID; refresh-token rotation preserves identity, while a different session or server cannot inherit the old grant. A project may have one native-session grant, in addition to its existing API grants. The Client sends only the selected model and bounded confirmed visible conversation history to the documented completion endpoint. The owner confirms each external submission. No project file paths, file tools or host execution capability are supplied. The authorization generation is checked before and after refreshing credentials; a revoked in-flight request is stopped cooperatively. Already transmitted data cannot be recalled.

The native session is reserved exclusively through the existing session mutex during a project generation, including terminal persistence. Diagnostics, connection-level chat, model probe, logout and forget cannot overlap it. The shared durable Chat store owns the receipt and visible history; the user may select another node/model on the next turn. No retry or fallback is automatic. The node catalog advertises chat_enabled separately from execution_enabled: Work and MCP queue submission remain explicitly unavailable. This is native session authentication plus ordinary streaming completions, not Tether relay, server-side tool registration or Work execution. Keep the existing connection diagnostic/chat for provider testing. A new login requires a fresh project grant. The real MAI server still needs testing.
