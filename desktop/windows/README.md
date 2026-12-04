# Lyra Client for Windows

The Windows host uses the same Rust `lyra-client` binary and embedded React UI as macOS. WinForms/WebView2 only supplies the desktop window and tray lifecycle. The Client is separate from Lyra Compute; it connects over the existing paired protocol, including to a Compute instance on the same PC.

## Build and install

Prerequisites: Rust MSVC toolchain and Visual Studio C++ Build Tools, Node.js/npm (see frontend/package.json), .NET 8 SDK (`winget install --id Microsoft.DotNet.SDK.8 --exact`; verify with `dotnet --list-sdks`), and Microsoft Edge WebView2 Runtime. For ARM64, install the ARM64 MSVC Rust target and matching compiler tools.

- Run `Build-Lyra-Client-Win.cmd` to build or rebuild the portable binaries in `target/windows-client/bin` and create `target/windows-client/Lyra Client.lnk`. No elevation or Compute installation is required. The build first pulls the current Git branch (fast-forward only), unless tracked changes exist or -LocalBuild is passed. Failed pulls stop the build. It does not automatically launch the Client. The generated `Start-Client.cmd` uses a relative path and remains usable if the build root is moved with its directory name unchanged.
- Close via the tray's Quit command before rebuilding the portable copy. Closing the window keeps the local MCP running.
- No automatic updates yet. To update manually, obtain the desired source revision and run the same build command again. A failed build never replaces the previous executable. Rebuilding replaces only `bin`, never `data`, `runtime` or `cache`. Rust and .NET intermediate files remain under the portable root; unchanged React assets and npm dependencies are reused. Delete the entire `target/windows-client` directory after quitting to remove this installation. The existing external source tree, build tools and model engines are not deleted. Existing AppData installations are not migrated or deleted.

The desktop host obtains the loopback owner URL only through the inherited private pipe; it does not open an external browser, expose a native command bridge or log the token. The WebView profile is temporary and lives under the portable root's `cache` directory. The Rust backend owns projects, credentials, pairing and tool authorization.

## Pi Runtime

Open System → Pi Runtime in Client and select a trusted official Node.js distribution containing `node.exe` and `node_modules/npm/bin/npm-cli.js`. Confirm installation of the official Pi package. The installer checks the registry lock and integrity entries, installs without lifecycle scripts, copies Node into a new generation under `target/windows-client/runtime`, scans for reparse points and hardlinks before granting AppContainer read/execute, and requires both a protected CLI smoke check and extension readiness before selecting the generation. Client data and project directories do not receive runtime ACL grants. Failed installation leaves the previous selection unchanged; npm diagnostics remain in a local `data/pi-install-*.log` file. No system Node installation or automatic update is performed. Use an owner-controlled local NTFS directory; do not share the portable root with untrusted writers. Windows build and protected execution still require native verification.
