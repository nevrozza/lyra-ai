import AppKit
import Darwin

// The Rust child remains the only owner of pairing, project authorization,
// MCP and the network link. No native command bridge is exposed to web content.
final class ClientApp: NSObject, NSApplicationDelegate, NSMenuItemValidation {
    private var child: Process?
    private var parentInput: FileHandle?
    private var childOutput: FileHandle?
    private var childError: FileHandle?
    private var startupDiagnostic: StartupDiagnostic?
    private var startupBytes = Data()
    private let address = URL(string: "http://127.0.0.1:8787/")!
    private var ready = false
    private var requestingCode = false
    private var resettingAccess = false
    private var opening = false
    private var quitting = false
    private var failed = false
    private var statusItem: NSStatusItem!
    private var statusLabel: NSMenuItem!
    private lazy var updater = SourceUpdater { [weak self] stage, revision in
        self?.prepareUpdate(stage: stage, revision: revision)
    }
    private var pendingUpdate: (stage: URL, revision: String)?
    private var startupInProgress = true
    private var portableReady = false

    func applicationDidFinishLaunching(_ notification: Notification) {
        installStatusMenu()
        let folder=Bundle.main.bundleURL.resolvingSymlinksInPath().deletingLastPathComponent()
        let marker=folder.appendingPathComponent(".lyra-client-portable")
        let fm=FileManager.default
        let attrs=try? fm.attributesOfItem(atPath: folder.path)
        let markerAttrs=try? fm.attributesOfItem(atPath: marker.path)
        let uid=Int(geteuid())
        let owner=(attrs?[.ownerAccountID] as? NSNumber)?.intValue
        let mode=(attrs?[.posixPermissions] as? NSNumber)?.intValue
        let markerOwner=(markerAttrs?[.ownerAccountID] as? NSNumber)?.intValue
        let markerMode=(markerAttrs?[.posixPermissions] as? NSNumber)?.intValue
        guard (attrs?[.type] as? FileAttributeType) == .typeDirectory,
              owner == uid, let permissions=mode, permissions & 0o077 == 0,
              (markerAttrs?[.type] as? FileAttributeType) == .typeRegular,
              markerOwner == uid, let markerPermissions=markerMode, markerPermissions & 0o077 == 0,
              (markerAttrs?[.size] as? NSNumber)?.intValue == 21,
              (markerAttrs?[.referenceCount] as? NSNumber)?.intValue == 1,
              (try? String(contentsOf: marker, encoding: .utf8)) == "lyra-client-portable\n" else {
            startupInProgress=false
            fail("Keep Lyra Client.app inside its private portable folder. Move the entire macos-client folder, not just the app, or rebuild it from source.")
            return
        }
        portableReady = true
        localStatus("Checking for updates…")
        // Do not admit MCP work until the single launch-time update attempt
        // has settled. No timer, wake check or window-reopen check.
        updater.checkAtStartup { [weak self] in self?.startInstalledClient() }
    }

    private func startInstalledClient() {
        guard startupInProgress, !quitting else { return }
        startupInProgress = false
        localStatus("Starting local client…")
        launch()
    }

    private func updateItem() -> NSMenuItem {
        let item = NSMenuItem(title: "Check for Updates…", action: #selector(checkUpdates(_:)), keyEquivalent: "")
        item.target = self
        return item
    }

    @objc private func checkUpdates(_ sender: Any?) {
        guard portableReady, !quitting, !startupInProgress else { return }
        updater.checkManually()
    }

    func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
        if menuItem.action == #selector(checkUpdates(_:)) {
            return portableReady && !quitting && !startupInProgress
        }
        if menuItem.action == #selector(openWindow(_:)) { return ready && !quitting && !opening }
        if menuItem.action == #selector(copyBrowserCode(_:)) || menuItem.action == #selector(resetBrowserAccess(_:)) { return ready && !quitting && !requestingCode }
        return true
    }

    private func prepareUpdate(stage: URL, revision: String) {
        guard !quitting else {
            updater.hideProgress()
            try? FileManager.default.removeItem(at: stage)
            return
        }
        pendingUpdate = (stage, revision)
        updater.showProgress("Waiting for local Client to stop…")
        NSApp.terminate(nil)
    }

    private func finishUpdate(childStatus: Int32) {
        guard let update = pendingUpdate else { return }
        pendingUpdate = nil
        guard childStatus == 0 else {
            updater.hideProgress()
            try? FileManager.default.removeItem(at: update.stage)
            let alert = NSAlert()
            alert.messageText = "Update not installed"
            alert.informativeText = "The local client did not shut down cleanly. The old app is unchanged. Reopen it and check local work."
            alert.runModal()
            NSApp.reply(toApplicationShouldTerminate: true)
            return
        }
        updater.showProgress("Installing verified application…")
        // File replacement and cleanup may take time. Keep the main run
        // loop free to repaint the progress panel while the disk work runs.
        let sourceUpdater = updater
        DispatchQueue.global(qos: .userInitiated).async {
            let result = Result { try sourceUpdater.install(stage: update.stage, revision: update.revision) }
            DispatchQueue.main.async { self.finishInstallation(result) }
        }
    }

    private func finishInstallation(_ result: Result<String?, Error>) {
        do {
            if let warning = try result.get() {
                let alert = NSAlert()
                alert.messageText = "Update installed"
                alert.informativeText = warning
                alert.runModal()
            }
            updater.showProgress("Restarting Lyra Client…")
            let config = NSWorkspace.OpenConfiguration()
            config.createsNewApplicationInstance = true
            NSWorkspace.shared.openApplication(at: Bundle.main.bundleURL.resolvingSymlinksInPath(), configuration: config) { app, error in
                DispatchQueue.main.async {
                    self.updater.hideProgress()
                    if app == nil || error != nil {
                        let alert = NSAlert()
                        alert.messageText = "Update installed, but restart failed"
                        alert.informativeText = "Open Lyra Client manually. If the new version is broken, rebuild and reinstall it."
                        alert.runModal()
                    }
                    NSApp.reply(toApplicationShouldTerminate: true)
                }
            }
        } catch {
            updater.hideProgress()
            let alert = NSAlert()
            alert.messageText = "Could not install update"
            alert.informativeText = error.localizedDescription
            alert.runModal()
            if startupInProgress {
                quitting = false
                NSApp.reply(toApplicationShouldTerminate: false)
                startInstalledClient()
            } else {
                NSApp.reply(toApplicationShouldTerminate: true)
            }
        }
    }

    private func installStatusMenu() {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        if let button = statusItem.button {
            let icon = NSImage(systemSymbolName: "network", accessibilityDescription: "Lyra Client")
            icon?.isTemplate = true
            button.image = icon
            if icon == nil { button.title = "Lyra" }
        }
        let menu = NSMenu()
        statusLabel = NSMenuItem(title: "Starting local client…", action: nil, keyEquivalent: "")
        statusLabel.isEnabled = false
        menu.addItem(statusLabel)
        let show = NSMenuItem(title: "Open Lyra Client", action: #selector(openWindow(_:)), keyEquivalent: "")
        show.target = self
        menu.addItem(show)
        let copy = NSMenuItem(title: "Copy browser access code", action: #selector(copyBrowserCode(_:)), keyEquivalent: "")
        copy.target = self
        menu.addItem(copy)
        let reset = NSMenuItem(title: "Reset browser access", action: #selector(resetBrowserAccess(_:)), keyEquivalent: "")
        reset.target = self
        menu.addItem(reset)
        menu.addItem(.separator())
        menu.addItem(updateItem())
        menu.addItem(.separator())
        menu.addItem(withTitle: "Quit Lyra Client", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        statusItem.menu = menu
    }

    private func localStatus(_ label: String) {
        statusLabel.title = label
        statusItem.button?.toolTip = "Lyra Client — " + label
    }

    @objc private func openWindow(_ sender: Any?) {
        guard ready, !quitting, !opening else { return }
        opening = true
        // Search only the user's default browser. If it does not support
        // Apple events, or automation is denied, use the normal URL handler.
        guard let app = NSWorkspace.shared.urlForApplication(toOpen: address),
              let id = Bundle(url: app)?.bundleIdentifier,
              !NSRunningApplication.runningApplications(withBundleIdentifier: id).isEmpty,
              let source = BrowserTabs.script(for: id) else {
            NSWorkspace.shared.open(address)
            opening = false
            return
        }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
        process.arguments = ["-e", source]
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        process.terminationHandler = { [weak self] task in
            DispatchQueue.main.async {
                guard let self = self else { return }
                self.opening = false
                if task.terminationStatus != 0 && self.ready && !self.quitting {
                    NSWorkspace.shared.open(self.address)
                }
            }
        }
        do { try process.run() }
        catch { opening = false; NSWorkspace.shared.open(address) }
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        openWindow(nil)
        return true
    }

    @objc private func copyBrowserCode(_ sender: Any?) {
        guard ready, !quitting, !requestingCode, let input = parentInput else { return }
        requestingCode = true
        do { try input.write(contentsOf: Data("CODE\n".utf8)) }
        catch { requestingCode = false; fail("Could not request a browser access code.") }
    }

    @objc private func resetBrowserAccess(_ sender: Any?) {
        guard ready, !quitting, !requestingCode, let input = parentInput else { return }
        let alert = NSAlert()
        alert.messageText = "Reset browser access?"
        alert.informativeText = "Every remembered browser will need a new access code."
        alert.addButton(withTitle: "Reset")
        alert.addButton(withTitle: "Cancel")
        guard alert.runModal() == .alertFirstButtonReturn else { return }
        requestingCode = true
        resettingAccess = true
        do { try input.write(contentsOf: Data("DROP\n".utf8)) }
        catch { requestingCode = false; resettingAccess = false; fail("Could not reset browser access.") }
    }

    private func launch() {
        let executable = Bundle.main.bundleURL
            .appendingPathComponent("Contents/MacOS/lyra-client")
        guard FileManager.default.isExecutableFile(atPath: executable.path) else {
            fail("The packaged Rust client is missing. Rebuild Lyra Client.app.")
            return
        }
        let process = Process()
        let input = Pipe()
        let output = Pipe()
        let errors = Pipe()
        let diagnostic = StartupDiagnostic()
        startupDiagnostic = diagnostic
        process.executableURL = executable
        process.arguments = ["serve", "--desktop"]
        process.currentDirectoryURL = Bundle.main.bundleURL.resolvingSymlinksInPath().deletingLastPathComponent()
        process.standardInput = input
        process.standardOutput = output
        // Never mix stderr with the private stdout protocol. Retain only
        // bounded startup diagnostics, and discard runtime stderr thereafter.
        process.standardError = errors
        childError = errors.fileHandleForReading
        errors.fileHandleForReading.readabilityHandler = { handle in
            let bytes = handle.availableData
            if bytes.isEmpty {
                handle.readabilityHandler = nil
                diagnostic.eof()
            } else {
                diagnostic.append(bytes)
            }
        }
        child = process
        parentInput = input.fileHandleForWriting
        childOutput = output.fileHandleForReading
        output.fileHandleForReading.readabilityHandler = { [weak self] handle in
            let bytes = handle.availableData
            if bytes.isEmpty { handle.readabilityHandler = nil }
            DispatchQueue.main.async { self?.receive(bytes) }
        }
        process.terminationHandler = { [weak self] finished in
            let status = finished.terminationStatus
            // The final stderr bytes can arrive after Process's exit callback.
            // Wait off the main thread, with a bound in case a descendant
            // inherited the pipe. Never block shutdown on diagnostic capture.
            DispatchQueue.global(qos: .utility).async {
                let detail = diagnostic.finish()
                DispatchQueue.main.async { self?.didExit(status, startupError: detail) }
            }
        }
        do {
            try process.run()
        } catch {
            childOutput?.readabilityHandler = nil
            childError?.readabilityHandler = nil
            childError = nil
            startupDiagnostic = nil
            child = nil
            closeInput()
            fail("Could not launch the packaged Rust client. Rebuild the app and check macOS permissions.")
            return
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 30) { [weak self] in
            guard let self = self, !self.ready, !self.quitting, !self.failed else { return }
            let detail = self.startupDiagnostic?.snapshot() ?? ""
            self.fail("Client startup did not complete. Close any other Lyra Client instance and try again." + (detail.isEmpty ? "" : "\n\n" + detail))
        }
    }

    private func receive(_ bytes: Data) {
        guard !failed, !quitting, !bytes.isEmpty else { return }
        startupBytes.append(bytes)
        guard startupBytes.count <= 1024 else { fail("Invalid Client response."); return }
        while let newline = startupBytes.firstIndex(of: 10) {
            let frame = Data(startupBytes[..<newline])
            startupBytes.removeSubrange(...newline)
            guard let line = String(data: frame, encoding: .utf8) else { fail("Invalid Client response."); return }
            if !ready && line == "LYRA_DESKTOP_READY" {
                ready = true
                startupDiagnostic?.discard()
                localStatus("Local MCP running")
                openWindow(nil)
            } else if ready && requestingCode && resettingAccess && line == "LYRA_BROWSER_RESET" {
                requestingCode = false
                resettingAccess = false
                localStatus("Browser access reset · copy a new code")
            } else if ready && requestingCode && line == "LYRA_BROWSER_ERROR" {
                requestingCode = false
                resettingAccess = false
                localStatus("Browser access request failed")
            } else if ready && requestingCode && !resettingAccess && line.range(of: "^LYRA_BROWSER [A-Za-z0-9_-]{43}$", options: .regularExpression) != nil {
                requestingCode = false
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(String(line.dropFirst("LYRA_BROWSER ".count)), forType: .string)
                localStatus("Browser code copied · valid for 60 s")
            } else { fail("Invalid Client response."); return }
        }
    }

    private func closeInput() {
        try? parentInput?.close()
        parentInput = nil
    }

    private func fail(_ message: String) {
        guard !failed, !quitting else { return }
        failed = true
        localStatus("Local client stopped")
        startupBytes.removeAll()
        ready = false
        requestingCode = false
        let alert = NSAlert()
        alert.messageText = "Lyra Client stopped"
        alert.informativeText = message + "\nQuit and reopen Lyra Client."
        NSApp.activate(ignoringOtherApps: true)
        alert.runModal()
        closeInput()
    }

    private func didExit(_ status: Int32, startupError: String) {
        childOutput?.readabilityHandler = nil
        childOutput = nil
        childError?.readabilityHandler = nil
        childError = nil
        startupDiagnostic = nil
        closeInput()
        child = nil
        if quitting {
            if pendingUpdate != nil { finishUpdate(childStatus: status) }
            else { NSApp.reply(toApplicationShouldTerminate: true) }
        } else {
            let detail = startupError.isEmpty ? "" : "\n\nStartup error:\n" + startupError
            fail("The local Rust client stopped (exit code \(status))." + detail)
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if updater.building {
            let alert = NSAlert()
            alert.messageText = "An update is being built"
            alert.informativeText = "Finish the build before quitting Lyra Client. The installed version is still running."
            alert.runModal()
            return .terminateCancel
        }
        guard child != nil else {
            if pendingUpdate != nil {
                quitting = true
                DispatchQueue.main.async { self.finishUpdate(childStatus: 0) }
                return .terminateLater
            }
            quitting = true
            return .terminateNow
        }
        // EOF asks the Rust supervisor to close and join its workspace
        // session before exiting. Keep the parent alive until child exit.
        quitting = true
        localStatus("Closing local client…")
        if pendingUpdate != nil { updater.showProgress("Waiting for local Client to stop…") }
        // Explicit stop does not depend on every inherited pipe writer
        // having closed. EOF remains a crash fallback.
        try? parentInput?.write(contentsOf: Data("STOP\n".utf8))
        closeInput()
        DispatchQueue.main.asyncAfter(deadline: .now() + 30) { [weak self] in
            guard let self = self, self.quitting, self.child != nil, self.pendingUpdate != nil else { return }
            self.updater.showProgress("Still waiting for local Client to stop…")
        }
        return .terminateLater
    }

}

// Fixed AppleScript programs contain only a public loopback origin. No
// credentials or untrusted page text are passed to the OS automation API.
enum BrowserTabs {
    static func script(for id: String) -> String? {
        let chromium = ["com.google.Chrome","com.google.Chrome.beta","com.microsoft.edgemac","com.brave.Browser","com.vivaldi.Vivaldi","company.thebrowser.Browser"]
        guard id == "com.apple.Safari" || chromium.contains(id) else { return nil }
        let select = id == "com.apple.Safari" ? "set current tab of w to t" : "set active tab index of w to i"
        return """
        with timeout of 5 seconds
            tell application id "\(id)"
                repeat with w in windows
                    set i to 0
                    repeat with t in tabs of w
                        set i to i + 1
                        set u to URL of t
                        if u is "http://127.0.0.1:8787" or u starts with "http://127.0.0.1:8787/" then
                            \(select)
                            set index of w to 1
                            activate
                            return
                        end if
                    end repeat
                end repeat
            end tell
        end timeout
        error "No existing tab"
        """
    }
}

let app = NSApplication.shared
let delegate = ClientApp()
app.delegate = delegate
app.setActivationPolicy(.accessory)
app.run()


// The startup error is shown locally, not uploaded, saved in the project,
// or mixed with the private browser-code pipe.
private final class StartupDiagnostic {
    private let lock = NSLock()
    private let completed = DispatchGroup()
    private var ended = false
    private var collecting = true
    private var bytes = Data()

    init() { completed.enter() }

    func append(_ chunk: Data) {
        lock.lock()
        defer { lock.unlock() }
        guard collecting else { return }
        bytes.append(chunk.suffix(8192))
        if bytes.count > 8192 { bytes = Data(bytes.suffix(8192)) }
    }

    func discard() {
        lock.lock()
        collecting = false
        bytes.removeAll()
        lock.unlock()
    }

    func eof() {
        lock.lock()
        defer { lock.unlock() }
        if !ended {
            ended = true
            completed.leave()
        }
    }

    func snapshot() -> String {
        lock.lock()
        defer { lock.unlock() }
        let text = String(decoding: bytes, as: UTF8.self)
        return String(text.unicodeScalars.filter {
            $0.value == 10 || $0.value == 9 || ($0.value >= 32 && !CharacterSet.controlCharacters.contains($0))
        }.map(String.init).joined().suffix(1800))
    }

    func finish() -> String {
        _ = completed.wait(timeout: .now() + 1)
        return snapshot()
    }
}
