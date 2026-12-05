# Client terminal security boundary

## Four owner-selectable modes

- `disabled` — no terminal.
- `ask_user` — exact one-shot human approval.
- `ask_orchestrator` — exact one-shot delegated decision; escalation is not approval.
- `sandbox` — automatic commands in the same mandatory sandbox; interactive stdin still needs explicit approval.

There is no full-access mode, and no fallback when the native backend cannot run. Approval never changes the operating-system isolation, network restrictions, filesystem grants or privilege level. The current native terminal only accepts a read-only project policy and private scratch; no build-output grants are enabled yet.

## Platform boundary

Linux uses unprivileged Bubblewrap, private namespaces, a minimal device tree, read-only host/toolchain and project mounts, dropped capabilities, seccomp and no_new_privs. The additional syscall denials cover privileged identity changes, host mount operations, kernel modules, reboot, tracing and cross-process memory. If the host requires elevated Bubblewrap or disallows the necessary namespaces, the command must fail rather than run outside isolation.

macOS uses the existing default-deny Seatbelt profile, with writable scratch only, restricted file/device access and no general network or privileged service IPC grant. Known privilege-elevation helpers are denied as defense in depth, not a complete executable denylist. The Client refuses native sandbox preparation when running with root or changed real/effective Unix IDs. The OS kernel remains part of the trusted computing base.

Windows native project terminals are unavailable until a project-scoped backend passes the same boundary tests. The older optional Windows local-check adapter is not accepted by this runtime.

Project registration refuses filesystem roots, protected OS directories, the running executable, enclosing installed macOS bundles and existing protected Lyra runtime/data locations. This is separate from the terminal sandbox and applies to guarded file tools. A source checkout is not the installed runtime, but a checkout containing the currently running executable cannot be registered as a project.

## Test coverage and residual risk

The native integration tests use disposable files, not real system mutation commands. They check read-only project files, scratch writes, external sentinel reads/writes through absolute paths and symlinks, non-root execution and benign sudo probing. Linux additionally checks NoNewPrivs, representative raw device visibility and Unix socket denial. Windows checks that unsupported execution fails without creating a session. CI must actually execute these tests before this is treated as verified.

The sandbox is not a proof against OS vulnerabilities, malicious host administrators, races with independent host processes, or all resource-exhaustion attacks. Third-party MCP servers are a separate trust boundary: their existing owner-approved invocations are not confined by this terminal sandbox, and are disabled when project file locks are active. Do not treat approval alone as isolation. No model or orchestrator may enable unrestricted native execution.
