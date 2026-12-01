# Lyra Client migration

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
   `client_pairing` credential primitives are implemented; TLS authentication,
   credential persistence and the dedicated listener are still pending. Never
   route the listener through the ordinary dashboard.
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
framing. A future adapter must supply an already authenticated TLS stream
(or equivalent) before calling `Link::start`. The library alone does not provide
encryption, authentication, heartbeat, network discovery or reconnect.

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
30 seconds. Idle streams are not timed out at this layer. Handlers must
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
The library does not yet provision certificates, perform the handshake,
persist secrets, rate limit enrollment attempts or revoke active devices.
A lost enrollment response requires a new locally generated offer.
