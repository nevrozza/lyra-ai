# Lyra Client for Windows

The Windows host uses the same Rust `lyra-client` binary and embedded React UI as macOS. WinForms/WebView2 only supplies the desktop window and tray lifecycle. The Client is separate from Lyra Compute; it connects over the existing paired protocol, including to a Compute instance on the same PC.

## Build and install

Prerequisites: Rust MSVC toolchain and Visual Studio C++ Build Tools, Node.js/npm (see frontend/package.json), .NET 8 SDK, and Microsoft Edge WebView2 Runtime. For ARM64, install the ARM64 MSVC Rust target and matching compiler tools.

- Run `Build-Lyra-Client-Win.cmd` to build or rebuild the portable binaries in `target/windows-client/bin` and create `target/windows-client/Lyra Client.lnk`. No elevation or Compute installation is required. The build does not automatically launch the Client. The generated `Start-Client.cmd` uses a relative path and remains usable if the build root is moved with its directory name unchanged.
- Close via the tray's Quit command before rebuilding the portable copy. Closing the window keeps the local MCP running.
- No automatic updates yet. To update manually, obtain the desired source revision and run the same build command again. A failed build never replaces the previous executable. Rebuilding replaces only `bin`, never `data`, `runtime` or `cache`. Rust and .NET intermediate files remain under the portable root; unchanged React assets and npm dependencies are reused. Delete the entire `target/windows-client` directory after quitting to remove this installation. The existing external source tree, build tools and model engines are not deleted. Existing AppData installations are not migrated or deleted.

The desktop host obtains the loopback owner URL only through the inherited private pipe; it does not open an external browser, expose a native command bridge or log the token. The WebView profile is temporary and lives under the portable root's `cache` directory. The Rust backend owns projects, credentials, pairing and tool authorization.

## Current limitation

The Windows Client can use the existing text/API paths. Automatic protected Pi runtime provisioning in the Client remains Unix-only and must be implemented and tested for Windows before declaring full Work-mode support. The installer does not install a Pi runtime or weaken the AppContainer boundary. macOS updating is unchanged.
