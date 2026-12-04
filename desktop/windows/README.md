# Lyra Client for Windows

Build with `Build-Lyra-Client-Win.cmd`, then open the generated shortcut in `target/windows-client`. The build pulls a clean Git checkout and reuses Cargo/frontend caches. No application is launched by the build.

Prerequisites: Rust MSVC toolchain, Visual Studio C++ Build Tools, Node.js/npm and Windows' built-in .NET Framework 4.x WinForms compiler. No .NET 8 SDK, WebView2 or NuGet restore is required.

The small tray controller starts the Rust Client, opens the default browser at **http://127.0.0.1:8787/** and attempts to select an existing Lyra Client tab using Windows UI Automation. Browser-tab reuse is best effort. In a new browser session, choose **Copy browser access code** in the tray and paste the short-lived, single-use code into the page. No special URL or owner bearer secret is passed to the browser launcher. Closing the browser does not stop local MCP or Pi; use Quit in the tray to drain the Client.

Rebuild after quitting. Only the portable bin directory is replaced, and data, runtime and Cargo caches remain. Old .NET SDK build caches may remain from previous builds; they are unused. External projects and system dependencies are not deleted.

## Pi Runtime

Open System → Pi Runtime in Client and select a trusted official Node.js distribution containing `node.exe` and `node_modules/npm/bin/npm-cli.js`. Confirm installation of the official Pi package. The installer checks the registry lock and integrity entries, installs without lifecycle scripts, copies Node into a new generation under `target/windows-client/runtime`, scans for reparse points and hardlinks before granting AppContainer read/execute, and requires both a protected CLI smoke check and extension readiness before selecting the generation. Client data and project directories do not receive runtime ACL grants. Failed installation leaves the previous selection unchanged; npm diagnostics remain in a local `data/pi-install-*.log` file. No system Node installation or automatic update is performed. Use an owner-controlled local NTFS directory; do not share the portable root with untrusted writers. Windows build and protected execution still require native verification.
