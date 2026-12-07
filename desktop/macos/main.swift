import AppKit
import Darwin

// The Rust child remains the only owner of pairing, project authorization,
// MCP and the network link. Only fixed lifecycle requests cross the private
// parent pipe; the native owner must confirm each browser-initiated action.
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
    private var pollingLauncher = false
    private var launcherPollID: UUID?
    private var handlingLauncher = false
    private var restartingClient = false
    private var launcherTimer: Timer?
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
    // An update is not an AppKit deferred termination. Its own state keeps
    // windows and the main event loop alive until installation is finished.
    private var updating = false
    private var updateCancelled = false
    private var restartHelper: Process?
    private var startupInProgress = true
    private var portableReady = false

    func applicationDidFinishLaunching(_ notification: Notification) {
        installStatusMenu()
        let timer = Timer(timeInterval: 1, repeats: true) { [weak self] _ in self?.pollLauncher() }
        RunLoop.main.add(timer, forMode: .common)
        launcherTimer = timer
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
        guard portableReady, !quitting, !startupInProgress, !updater.busy, !pollingLauncher else { return }
        updater.checkManually()
    }

    func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
        if menuItem.action == #selector(cancelUpdate(_:)) {
            return updating && pendingUpdate != nil && child != nil && !updateCancelled
        }
        if menuItem.action == #selector(NSApplication.terminate(_:)) { return !updating }
        if menuItem.action == #selector(checkUpdates(_:)) {
            return portableReady && !quitting && !startupInProgress && !updater.busy && !pollingLauncher && !handlingLauncher
        }
        if menuItem.action == #selector(openWindow(_:)) { return ready && !quitting && !opening }
        if menuItem.action == #selector(copyBrowserCode(_:)) || menuItem.action == #selector(resetBrowserAccess(_:)) { return ready && !quitting && !requestingCode && !pollingLauncher && !handlingLauncher }
        return true
    }

    private func prepareUpdate(stage: URL, revision: String) {
        guard !quitting, !updating else {
            updater.hideProgress()
            try? FileManager.default.removeItem(at: stage)
            return
        }
        pendingUpdate = (stage, revision)
        updating = true
        updateCancelled = false
        quitting = true
        statusItem.menu?.items.first(where: { $0.action == #selector(cancelUpdate(_:)) })?.isHidden = child == nil
        localStatus("Closing local client for update…")
        updater.showProgress("Waiting for local Client to stop…")
        guard child != nil else {
            finishUpdate(childStatus: 0)
            return
        }
        requestChildStop()
        DispatchQueue.main.asyncAfter(deadline: .now() + 30) { [weak self] in
            guard let self = self, self.updating, self.child != nil, !self.updateCancelled else { return }
            self.localStatus("Waiting for local client · update can be cancelled")
            self.updater.showProgress("Still waiting for local Client to stop…")
        }
    }

    private func requestChildStop() {
        // Explicit stop avoids dependence on inherited pipe writers.
        try? parentInput?.write(contentsOf: Data("STOP\n".utf8))
        closeInput()
    }

    @objc private func cancelUpdate(_ sender: Any?) {
        guard updating, pendingUpdate != nil, child != nil, !updateCancelled else { return }
        // Do not kill or restart a child that may still own workspace locks.
        // Cancellation discards the candidate only after the clean stop.
        updateCancelled = true
        localStatus("Update cancelled · waiting for local client to stop")
        updater.showProgress("Update cancelled · waiting for local Client to stop…")
    }

    private func finishUpdate(childStatus: Int32) {
        guard updating, let update = pendingUpdate else { return }
        pendingUpdate = nil
        statusItem.menu?.items.first(where: { $0.action == #selector(cancelUpdate(_:)) })?.isHidden = true
        if updateCancelled || childStatus != 0 {
            updater.hideProgress()
            try? FileManager.default.removeItem(at: update.stage)
            let cancelled = updateCancelled
            updating = false
            localStatus(cancelled ? "Update cancelled" : "Update not installed")
            let alert = NSAlert()
            alert.messageText = cancelled ? "Update cancelled" : "Update not installed"
            alert.informativeText = cancelled
                ? "The old app is unchanged. Reopen Lyra Client to resume."
                : "The local client did not shut down cleanly (exit code " + String(childStatus) + "). The old app is unchanged. Reopen it and check local work."
            NSApp.activate(ignoringOtherApps: true)
            alert.runModal()
            NSApp.terminate(nil)
            return
        }
        localStatus("Installing verified application…")
        updater.showProgress("Installing verified application…")
        // The main event loop remains responsive while the bundle is replaced.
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
                NSApp.activate(ignoringOtherApps: true)
                alert.runModal()
            }
            localStatus("Restarting Lyra Client…")
            updater.showProgress("Restarting Lyra Client…")
            do {
                try scheduleRelaunch()
            } catch {
                updater.hideProgress()
                let alert = NSAlert()
                alert.messageText = "Update installed, but restart failed"
                alert.informativeText = "Open Lyra Client manually. " + error.localizedDescription
                NSApp.activate(ignoringOtherApps: true)
                alert.runModal()
            }
            // The helper waits for THIS process to exit before asking
            // LaunchServices to open the replaced bundle. No callback from
            // LaunchServices can keep the old menu-bar process alive.
            updating = false
            updater.hideProgress()
            NSApp.terminate(nil)
        } catch {
            updater.hideProgress()
            updating = false
            localStatus("Update installation failed")
            let alert = NSAlert()
            alert.messageText = "Could not install update"
            alert.informativeText = error.localizedDescription
            NSApp.activate(ignoringOtherApps: true)
            alert.runModal()
            if startupInProgress && FileManager.default.isExecutableFile(atPath: Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/lyra-client").path) {
                quitting = false
                startInstalledClient()
            } else {
                NSApp.terminate(nil)
            }
        }
    }

    private func scheduleRelaunch() throws {
        let helper = Process()
        helper.executableURL = URL(fileURLWithPath: "/bin/sh")
        // Constant program; PID and owner-controlled app path are positional
        // arguments, never interpolated into shell or AppleScript source.
        let script = """
        remaining=60
        while kill -0 "$1" 2>/dev/null; do
            if [ "$remaining" -le 0 ]; then
                /usr/bin/osascript -e 'display alert "Lyra Client restart timed out" message "Close the old Lyra Client and open the updated app manually."' >/dev/null 2>&1
                exit 1
            fi
            /bin/sleep 1
            remaining=$((remaining - 1))
        done
        if ! /usr/bin/open -n "$2"; then
            /usr/bin/osascript -e 'display alert "Lyra Client restart failed" message "The update is installed. Open Lyra Client manually."' >/dev/null 2>&1
            exit 1
        fi
        """
        helper.arguments = ["-c", script, "lyra-relaunch", String(getpid()), Bundle.main.bundleURL.resolvingSymlinksInPath().path]
        helper.currentDirectoryURL = URL(fileURLWithPath: "/", isDirectory: true)
        helper.standardInput = FileHandle.nullDevice
        helper.standardOutput = FileHandle.nullDevice
        helper.standardError = FileHandle.nullDevice
        try helper.run()
        restartHelper = helper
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
        let cancel = NSMenuItem(title: "Cancel Update", action: #selector(cancelUpdate(_:)), keyEquivalent: "")
        cancel.target = self
        cancel.isHidden = true
        menu.addItem(cancel)
        menu.addItem(.separator())
        menu.addItem(withTitle: "Quit Lyra Client", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        statusItem.menu = menu
    }

    private func localStatus(_ label: String) {
        statusLabel.title = label
        statusItem.button?.toolTip = "Lyra Client — " + label
    }

    @objc private func openWindow(_ sender: Any?) {
        openBrowser(refresh: false)
    }

    private func openBrowser(refresh: Bool) {
        guard ready, !quitting, !opening else { return }
        opening = true
        // Search only the user's default browser. If it does not support
        // Apple events, or automation is denied, use the normal URL handler.
        guard let app = NSWorkspace.shared.urlForApplication(toOpen: address),
              let id = Bundle(url: app)?.bundleIdentifier,
              !NSRunningApplication.runningApplications(withBundleIdentifier: id).isEmpty,
              let source = BrowserTabs.script(for: id, refresh: refresh) else {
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
        guard ready, !quitting, !requestingCode, !pollingLauncher, !handlingLauncher, let input = parentInput else { return }
        requestingCode = true
        do { try input.write(contentsOf: Data("CODE\n".utf8)) }
        catch { requestingCode = false; fail("Could not request a browser access code.") }
    }

    @objc private func resetBrowserAccess(_ sender: Any?) {
        guard ready, !quitting, !requestingCode, !pollingLauncher, !handlingLauncher, let input = parentInput else { return }
        handlingLauncher = true
        defer { handlingLauncher = false }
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
            DispatchQueue.main.async { [weak self] in
                guard let self = self, self.childOutput === handle else { return }
                self.receive(bytes)
            }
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
            guard let self = self, self.child === process, !self.ready, !self.quitting, !self.failed else { return }
            let detail = self.startupDiagnostic?.snapshot() ?? ""
            self.fail("Client startup did not complete. Close any other Lyra Client instance and try again." + (detail.isEmpty ? "" : "\n\n" + detail))
        }
    }

    private func pollLauncher() {
        guard ready, !quitting, !requestingCode, !pollingLauncher, !handlingLauncher, !updater.busy, let input = parentInput else { return }
        pollingLauncher = true
        do { try input.write(contentsOf: Data("MENU\n".utf8)) }
        catch { pollingLauncher = false; fail("Could not contact local Client."); return }
        // Do not wait forever for a hung pipe, nor let an old timer fail a
        // replacement child or a later successful poll.
        let request = UUID()
        launcherPollID = request
        DispatchQueue.main.asyncAfter(deadline: .now() + 30) { [weak self] in
            guard let self = self, self.pollingLauncher, self.launcherPollID == request, !self.quitting else { return }
            self.pollingLauncher = false
            self.fail("Local Client did not respond to its launcher.")
        }
    }

    private func handleLauncher(_ line: String) {
        guard line != "LYRA_MENU_NONE", !handlingLauncher, !quitting, !updater.busy else { return }
        if line == "LYRA_MENU_PICK_FILES" {
            handlingLauncher = true
            defer { handlingLauncher = false }
            let panel = NSOpenPanel()
            panel.title = "Choose reference files"
            panel.canChooseDirectories = false
            panel.canChooseFiles = true
            panel.allowsMultipleSelection = true
            NSApp.activate(ignoringOtherApps: true)
            let paths = panel.runModal() == .OK ? panel.urls.map { $0.path } : []
            let hex = paths.joined(separator: "\u{0}").utf8.map { String(format: "%02x", Int($0)) }.joined()
            guard ready, !quitting, let input = parentInput else { return }
            do { try input.write(contentsOf: Data(("PICK_FILES\n" + hex + "\n").utf8)) }
            catch { fail("Could not return selected files.") }
            return
        }
        if line == "LYRA_MENU_PICK_FOLDER" {
            handlingLauncher = true
            defer { handlingLauncher = false }
            let panel = NSOpenPanel()
            panel.title = "Choose project folder"
            panel.canChooseDirectories = true
            panel.canChooseFiles = false
            panel.allowsMultipleSelection = false
            panel.canCreateDirectories = true
            NSApp.activate(ignoringOtherApps: true)
            let path = panel.runModal() == .OK ? panel.url?.path : nil
            let hex = path?.utf8.map { String(format: "%02x", Int($0)) }.joined() ?? ""
            guard ready, !quitting, let input = parentInput else { return }
            do { try input.write(contentsOf: Data(("PICK\n" + hex + "\n").utf8)) }
            catch { fail("Could not return selected folder.") }
            return
        }
        let title: String
        switch line {
        case "LYRA_MENU_UPDATE": title = "Check for updates?"
        case "LYRA_MENU_RESTART": title = "Restart local Client?"
        case "LYRA_MENU_LOGS": title = "Open Client data and logs?"
        case "LYRA_MENU_QUIT": title = "Quit Lyra Client?"
        default: fail("Invalid launcher response."); return
        }
        handlingLauncher = true
        defer { handlingLauncher = false }
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = "Requested from the local dashboard. Restarting or quitting may interrupt active work."
        alert.addButton(withTitle: "Continue")
        alert.addButton(withTitle: "Cancel")
        NSApp.activate(ignoringOtherApps: true)
        guard alert.runModal() == .alertFirstButtonReturn, ready, !quitting else { return }
        switch line {
        case "LYRA_MENU_UPDATE": checkUpdates(nil)
        case "LYRA_MENU_RESTART":
            restartingClient = true
            quitting = true
            localStatus("Restarting local client…")
            requestChildStop()
        case "LYRA_MENU_LOGS":
            let data = Bundle.main.bundleURL.resolvingSymlinksInPath().deletingLastPathComponent().appendingPathComponent("data", isDirectory: true).appendingPathComponent("logs", isDirectory: true)
            NSWorkspace.shared.open(data)
        case "LYRA_MENU_QUIT": NSApp.terminate(nil)
        default: break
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
                // Existing tabs may still run JS from before the revision
                // watcher was introduced. Reload once on child readiness.
                openBrowser(refresh: true)
            } else if ready && pollingLauncher && line.hasPrefix("LYRA_MENU_") {
                pollingLauncher = false
                handleLauncher(line)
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

    // Only offer a repair for the private portable layout, not arbitrary
    // startup errors or an app that has been separated from its marker.
    private func dataPermissionFix(_ message: String) -> String? {
        let lower = message.lowercased()
        guard lower.contains("owner-private") || lower.contains("private to the owner") ||
              (lower.contains("client data") && lower.contains("permission denied")) else { return nil }
        let root = Bundle.main.bundleURL.resolvingSymlinksInPath().deletingLastPathComponent()
        let marker = root.appendingPathComponent(".lyra-client-portable")
        guard (try? String(contentsOf: marker, encoding: .utf8)) == "lyra-client-portable\n" else { return nil }
        let quoted = "'" + root.path.replacingOccurrences(of: "'", with: "'\\''") + "'"
        return """
        (
          root=\(quoted)
          fix_dir() {
            if [ -e "$1" ] || [ -L "$1" ]; then
              [ -d "$1" ] && [ ! -L "$1" ] && [ -O "$1" ] || { printf 'Unsafe directory: %s\\n' "$1" >&2; return 1; }
              /bin/chmod -h 700 "$1" || return 1
            fi
          }
          marker="$root/.lyra-client-portable"
          [ -f "$marker" ] && [ ! -L "$marker" ] && [ -O "$marker" ] &&
            [ "$(/bin/cat "$marker")" = lyra-client-portable ] || { echo 'Invalid portable folder'; exit 1; }
          fix_dir "$root" && fix_dir "$root/data" || exit 1
          for name in agents connections auth projects pi logs; do
            fix_dir "$root/data/$name" || exit 1
          done
        )
        """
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
        let fix = dataPermissionFix(message)
        alert.informativeText = message + (fix == nil ? "\nQuit and reopen Lyra Client." :
            "\n\nQuick fix: copy the command below, quit Lyra Client, paste it into Terminal and reopen the app. It only restricts permissions on existing owner-owned data directories.")
        alert.addButton(withTitle: "OK")
        if let fix = fix {
            let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: 440, height: 140))
            scroll.hasVerticalScroller = true
            scroll.borderType = .bezelBorder
            let field = NSTextView(frame: scroll.bounds)
            field.string = fix
            field.isEditable = false
            field.isSelectable = true
            field.font = NSFont.monospacedSystemFont(ofSize: 11, weight: .regular)
            field.autoresizingMask = [.width]
            scroll.documentView = field
            alert.accessoryView = scroll
            alert.addButton(withTitle: "Copy quick fix")
        }
        NSApp.activate(ignoringOtherApps: true)
        if alert.runModal() == .alertSecondButtonReturn, let fix = fix {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(fix, forType: .string)
        }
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
        if restartingClient {
            restartingClient = false
            quitting = false
            ready = false
            pollingLauncher = false
            requestingCode = false
            resettingAccess = false
            startupBytes.removeAll()
            if status == 0 { launch() }
            else { fail("Client did not shut down cleanly. Restart cancelled.") }
        } else if updating {
            finishUpdate(childStatus: status)
        } else if quitting {
            NSApp.reply(toApplicationShouldTerminate: true)
        } else {
            let detail = startupError.isEmpty ? "" : "\n\nStartup error:\n" + startupError
            fail("The local Rust client stopped (exit code \(status))." + detail)
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if updating || restartingClient { return .terminateCancel }
        if updater.busy {
            let alert = NSAlert()
            alert.messageText = "An update is in progress"
            alert.informativeText = "Finish the update check or build before quitting Lyra Client. The installed version is still running."
            alert.runModal()
            return .terminateCancel
        }
        guard child != nil else {
            quitting = true
            return .terminateNow
        }
        // EOF asks the Rust supervisor to close and join its workspace
        // session before exiting. Keep the parent alive until child exit.
        quitting = true
        localStatus("Closing local client…")
        requestChildStop()
        return .terminateLater
    }

}

// Fixed AppleScript programs contain only a public loopback origin. No
// credentials or untrusted page text are passed to the OS automation API.
enum BrowserTabs {
    static func script(for id: String, refresh: Bool = false) -> String? {
        let chromium = ["com.google.Chrome","com.google.Chrome.beta","com.microsoft.edgemac","com.brave.Browser","com.vivaldi.Vivaldi","company.thebrowser.Browser"]
        guard id == "com.apple.Safari" || chromium.contains(id) else { return nil }
        let select = id == "com.apple.Safari" ? "set current tab of w to t" : "set active tab index of w to i"
        // Safari supports navigation by assigning the tab URL; Chromium
        // exposes an explicit reload command. Never send JS or keystrokes.
        let reload = !refresh ? "" : (id == "com.apple.Safari" ? "set URL of t to u" : "reload t")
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
                            \(reload)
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
