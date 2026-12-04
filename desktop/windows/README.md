# Lyra Client for Windows

The Windows host uses the same Rust `lyra-client` binary and embedded React UI as macOS. WinForms/WebView2 only supplies the desktop window and tray lifecycle. The Client is separate from Lyra Compute; it connects over the existing paired protocol, including to a Compute instance on the same PC.

## Build and install

Prerequisites: Rust MSVC toolchain and Visual Studio C++ Build Tools, Node.js/npm (see frontend/package.json), .NET 8 SDK, and Microsoft Edge WebView2 Runtime. For ARM64, install the ARM64 MSVC Rust target and matching compiler tools.

- Run `Build-Lyra-Client-App.cmd` to build a standalone folder in `target/windows-client/Lyra Client`.
- Run `Install-Lyra-Client.cmd` to build and install into the current user's LocalAppData/Programs/Lyra Client and create a Start menu shortcut. No elevation or Compute installation is required.
- Close via the tray's Quit command before rebuilding/reinstalling the installed copy. Closing the window keeps the local MCP running.
- No automatic updates yet. To update manually, obtain the desired source revision and run the same installer again. A failed build never replaces the installed executable.

The desktop host obtains the loopback owner URL only through the inherited private pipe; it does not open an external browser, expose a native command bridge or log the token. The WebView profile is temporary. The Rust backend owns projects, credentials, pairing and tool authorization.

## Current limitation

The Windows Client can use the existing text/API paths. Automatic protected Pi runtime provisioning in the Client remains Unix-only and must be implemented and tested for Windows before declaring full Work-mode support. The installer does not install a Pi runtime or weaken the AppContainer boundary. macOS updating is unchanged.
