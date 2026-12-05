# Client terminal security boundary

## Four owner-selectable modes

- `disabled` — no terminal.
- `ask_user` — exact one-shot human approval.
- `ask_orchestrator` — exact one-shot delegated decision; escalation is not approval.
- `sandbox` — automatic commands in the same mandatory sandbox; interactive stdin still needs explicit approval.

There is no full-access mode, and no fallback when the native backend cannot run. Approval never changes the operating-system isolation, network restrictions, filesystem grants or privilege level. The terminal accepts only an exact owner-authorized project-root policy and private scratch. There are no separate build-output directory grants. New projects grant the selected root; existing projects retain read-only terminal access until their owner confirms the expanded root scope once in project settings. Review and any project with either file-write or file-delete disabled remain read-only. A read-only synchronous check is available independently. Writable terminal processes cannot overlap other workers' file reservations; guarded mutations and reads are excluded while a native process is active. Previously read file versions and write preparations are invalidated on writable launches; conflicts are preserved.

## Inference providers

Compute, API and Open WebUI Work use the same local Pi workspace and terminal policy. The external provider never executes host commands directly. An existing owner-authorized Work grant is required, and Chat-only sessions do not gain terminal access. Switching providers does not change the root, approvals, write/delete locks or OS isolation. Terminal output requested by a worker becomes part of that worker's inference context, including for authorized external models. The queue's shared cancellation flag, grant revocation and (for Compute) link loss stop local processes even while inference is running. Unsupported native backends expose no terminal tools.

## Platform boundary

Linux uses unprivileged Bubblewrap, private namespaces, a minimal device tree, read-only host/toolchain mounts and a project mount matching its owner-authorized permissions, a read-only synthetic namespace root (the project and scratch submounts retain their own permissions), dropped capabilities, seccomp and no_new_privs. The additional syscall denials cover privileged identity changes, host mount operations, kernel modules, reboot, tracing and cross-process memory. If the host requires elevated Bubblewrap or disallows the necessary namespaces, the command must fail rather than run outside isolation.

macOS uses the existing default-deny Seatbelt profile, with writable scratch and, only when authorized, the project root (not its parent), restricted file/device access and no general network or privileged service IPC grant. Known privilege-elevation helpers are denied as defense in depth, not a complete executable denylist. The Client refuses native sandbox preparation when running with root or changed real/effective Unix IDs. The OS kernel remains part of the trusted computing base.

Windows native project terminals are unavailable until a project-scoped backend passes the same boundary tests. The older optional Windows local-check adapter is not accepted by this runtime.

Project registration refuses filesystem roots, protected OS directories, the running executable, enclosing installed macOS bundles and existing protected Lyra runtime/data locations. This is separate from the terminal sandbox and applies to guarded file tools. A source checkout is not the installed runtime, but a checkout containing the currently running executable cannot be registered as a project.

## Test coverage and residual risk

The native integration tests use disposable files, not real system mutation commands. They check read-only project files, scratch writes, ordinary project writes/create/rename/delete under a writable grant, root binding, external sentinel reads/writes through absolute paths and symlinks, non-root execution and benign sudo probing. Linux additionally checks NoNewPrivs, representative raw device visibility and Unix socket denial. Windows checks that unsupported execution fails without creating a session. CI must actually execute these tests before this is treated as verified.

The sandbox is not a proof against OS vulnerabilities, malicious host administrators, races with independent host processes, or all resource-exhaustion attacks. Third-party MCP servers are a separate trust boundary: their existing owner-approved invocations are not confined by this terminal sandbox, and are disabled when project file locks are active. Do not treat approval alone as isolation. No model or orchestrator may enable unrestricted native execution.

## Chat console

The Client terminal reactor publishes bounded stdout/stderr tails (up to 4096 source bytes per stream), command, status and exit code to the exact admitted launch row. Console updates are display-only and do not enter model prompts or public MCP conversation receipts. The owner UI can request a stop using the existing authenticated one-shot approval mailbox. The bounded preview is checkpointed with local Work history, not a complete log archive; model-requested raw log pages retain their existing rules. A stale running preview is marked unknown when execution settles without a confirmed terminal snapshot. Model-facing session logs still expire with the terminal runtime. Completed commands are copied to a separate private, bounded archive before session cleanup. Each archive uses the task identity plus its unique launch identity, stores both original byte streams atomically, and is readable only through the authenticated owner UI in 16 KiB pages (displayed as inert lossy UTF-8). The 64 MiB capture limit per stream remains; total archive storage is capped at 2 GiB and 4096 entries. No automatic eviction of other chats: an exhausted quota or write error leaves the existing preview and reports that the full log could not be saved. Deleting conversation history removes associated archives; archiving a chat does not. Cleanup is retried on startup. A crash before completion/archive publication may lose raw logs, and older sessions cannot be retroactively recovered.

## Long-running commands

The project owner may opt into terminal deadlines up to 3600 seconds. Missing settings and new projects retain the 300-second maximum; Review and legacy synchronous checks retain that maximum regardless of the opt-in. The default for an omitted timeout is always 300 seconds. The four approval modes and mandatory native sandbox are unchanged. `terminal_poll` may block for up to 30000 ms and returns on settlement or cancellation; the Client continues publishing console previews and checking cancellation during that wait. Approval and owner stop remain bound to the exact launch. Commands are still task-scoped, offline, limited to one active native process per project lease, and excluded from guarded file access while running. They do not survive finish_task, cancellation or Client shutdown. This supports long offline builds/tests and bounded watch commands, not detached background services or listening network dev servers.

## Isolated local network

On supported Linux Client hosts, the project owner may opt into private loopback networking. The worker must request it explicitly for a particular terminal launch; omitted requests, Review and legacy checks remain offline. The approval includes the exact isolated_network flag. Bubblewrap still unshares networking and the seccomp profile permits only IPv4/IPv6 socket creation, denying Unix sockets and socketpair in this mode. This supports a server and test client within the same command namespace. There is no host loopback, LAN, internet, port publication or cross-command networking. macOS and Windows do not expose this capability. Tests verify a host listener cannot be reached and private loopback works. Dependency fetching and browser port forwarding require a separately constrained broker; no host network fallback is permitted.
