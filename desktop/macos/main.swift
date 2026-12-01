import AppKit
import WebKit
#if LYRA_SPARKLE
import Sparkle
#endif

// The Rust child remains the only owner of pairing, project authorization,
// MCP and the network link. No native command bridge is exposed to web content.
final class ClientApp: NSObject, NSApplicationDelegate, WKNavigationDelegate, WKUIDelegate {
    private var window: NSWindow!
    private var web: WKWebView?
    private var child: Process?
    private var parentInput: FileHandle?
    private var childOutput: FileHandle?
    private var startupBytes = Data()
    private var ownerURL: URL?
    private var quitting = false
    private var failed = false
    private var statusItem: NSStatusItem!
    private var statusLabel: NSMenuItem!
    #if LYRA_SPARKLE
    private var updater: SPUStandardUpdaterController!
    #endif

    func applicationDidFinishLaunching(_ notification: Notification) {
        #if LYRA_SPARKLE
        updater = SPUStandardUpdaterController(startingUpdater: true, updaterDelegate: nil, userDriverDelegate: nil)
        #endif
        installMenu()
        installStatusMenu()
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 820, height: 800),
                          styleMask: [.titled, .closable, .miniaturizable, .resizable],
                          backing: .buffered, defer: false)
        window.title = "Lyra Client"
        window.minSize = NSSize(width: 440, height: 400)
        window.isReleasedWhenClosed = false
        window.center()
        showStatus("Starting Lyra Client…")
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        launch()
    }

    private func installMenu() {
        let menu = NSMenu()
        let appItem = NSMenuItem()
        menu.addItem(appItem)
        let appMenu = NSMenu()
        #if LYRA_SPARKLE
        appMenu.addItem(updateItem())
        appMenu.addItem(.separator())
        #endif
        appMenu.addItem(withTitle: "Quit Lyra Client", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        appItem.submenu = appMenu
        let editItem = NSMenuItem()
        menu.addItem(editItem)
        let edit = NSMenu(title: "Edit")
        for (title, action, key) in [
            ("Undo", "undo:", "z"), ("Redo", "redo:", "Z"),
            ("Cut", "cut:", "x"), ("Copy", "copy:", "c"),
            ("Paste", "paste:", "v"), ("Select All", "selectAll:", "a")
        ] {
            edit.addItem(withTitle: title, action: NSSelectorFromString(action), keyEquivalent: key)
        }
        editItem.submenu = edit
        let projectsItem = NSMenuItem()
        menu.addItem(projectsItem)
        let projects = NSMenu(title: "Projects")
        let choose = NSMenuItem(title: "Choose Project Folder…", action: #selector(chooseFolder(_:)), keyEquivalent: "o")
        choose.keyEquivalentModifierMask = [.command, .shift]
        choose.target = self
        projects.addItem(choose)
        projectsItem.submenu = projects
        NSApp.mainMenu = menu
    }

    #if LYRA_SPARKLE
    private func updateItem() -> NSMenuItem {
        let item = NSMenuItem(title: "Check for Updates…", action: #selector(SPUStandardUpdaterController.checkForUpdates(_:)), keyEquivalent: "")
        item.target = updater
        return item
    }
    #endif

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
        menu.addItem(.separator())
        #if LYRA_SPARKLE
        menu.addItem(updateItem())
        menu.addItem(.separator())
        #endif
        menu.addItem(withTitle: "Quit Lyra Client", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        statusItem.menu = menu
    }

    private func localStatus(_ label: String) {
        statusLabel.title = label
        statusItem.button?.toolTip = "Lyra Client — " + label
    }

    @objc private func openWindow(_ sender: Any?) {
        guard !quitting else { return }
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        openWindow(nil)
        return true
    }

    @objc private func chooseFolder(_ sender: Any?) {
        guard !quitting, !failed, let browser = web, isLocal(browser.url) else { return }
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = true
        panel.prompt = "Choose"
        panel.beginSheetModal(for: window) { response in
            guard response == .OK, let path = panel.url?.path,
                  !self.quitting, !self.failed, self.web === browser,
                  self.isLocal(browser.url) else { return }
            // Choosing a directory only fills the existing form. The Rust
            // registry still validates it and requires the owner to Add.
            browser.callAsyncJavaScript("""
                const field = document.getElementById('project-root');
                if (field) {
                    field.value = path;
                    field.focus();
                    field.scrollIntoView({block: 'center'});
                }
                """, arguments: ["path": path], in: nil, in: .page, completionHandler: nil)
        }
    }

    private func showStatus(_ message: String) {
        let view = NSView()
        let label = NSTextField(wrappingLabelWithString: message)
        label.alignment = .center
        label.font = .systemFont(ofSize: 15)
        label.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(label)
        NSLayoutConstraint.activate([
            label.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            label.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            label.widthAnchor.constraint(lessThanOrEqualToConstant: 360),
            label.leadingAnchor.constraint(greaterThanOrEqualTo: view.leadingAnchor, constant: 24),
            label.trailingAnchor.constraint(lessThanOrEqualTo: view.trailingAnchor, constant: -24)
        ])
        window.contentView = view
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
        process.executableURL = executable
        process.arguments = ["serve", "--desktop"]
        process.currentDirectoryURL = FileManager.default.homeDirectoryForCurrentUser
        process.standardInput = input
        process.standardOutput = output
        // Do not log the readiness URL or arbitrary peer content. The CLI
        // launch remains available for detailed local diagnostics.
        process.standardError = FileHandle.nullDevice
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
            DispatchQueue.main.async { self?.didExit(status) }
        }
        do {
            try process.run()
        } catch {
            childOutput?.readabilityHandler = nil
            child = nil
            closeInput()
            fail("Could not launch the packaged Rust client. Rebuild the app and check macOS permissions.")
            return
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 30) { [weak self] in
            guard let self = self, self.ownerURL == nil, !self.quitting, !self.failed else { return }
            self.fail("Client startup did not complete. Close any other Lyra Client instance and try again.")
        }
    }

    private func receive(_ bytes: Data) {
        guard ownerURL == nil, !failed, !quitting else { return }
        if bytes.isEmpty { return } // terminationHandler reports the exit
        startupBytes.append(bytes)
        guard startupBytes.count <= 1024 else {
            fail("Invalid client startup response.")
            return
        }
        guard let newline = startupBytes.firstIndex(of: 10) else { return }
        let prefix = "LYRA_DESKTOP_READY "
        guard let line = String(data: startupBytes[..<newline], encoding: .utf8),
              line.hasPrefix(prefix),
              let url = URL(string: String(line.dropFirst(prefix.count))),
              url.scheme == "http", url.host == "127.0.0.1", url.port == 8787,
              url.path == "/", url.user == nil, url.password == nil, url.query == nil,
              let fragment = url.fragment, fragment.utf8.count == 43,
              fragment.utf8.allSatisfy({ (65...90).contains($0) || (97...122).contains($0)
                  || (48...57).contains($0) || $0 == 45 || $0 == 95 })
        else {
            fail("Invalid client startup response.")
            return
        }
        startupBytes.removeAll()
        ownerURL = url
        localStatus("Local MCP running")
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        let browser = WKWebView(frame: .zero, configuration: configuration)
        browser.navigationDelegate = self
        browser.uiDelegate = self
        web = browser
        window.contentView = browser
        browser.load(URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData))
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
        ownerURL = nil
        web?.stopLoading()
        web = nil
        showStatus(message + "\n\nQuit and reopen Lyra Client. For detailed diagnostics, use the existing CLI launcher.")
        closeInput()
    }

    private func didExit(_ status: Int32) {
        childOutput?.readabilityHandler = nil
        childOutput = nil
        closeInput()
        child = nil
        if quitting {
            NSApp.reply(toApplicationShouldTerminate: true)
        } else {
            fail("The local Rust client stopped (exit code \(status)).")
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard child != nil else { return .terminateNow }
        // EOF asks the Rust supervisor to close and join its workspace
        // session before exiting. Keep the parent alive until child exit.
        quitting = true
        localStatus("Closing local client…")
        web?.stopLoading()
        showStatus("Closing local workspace sessions…")
        closeInput()
        return .terminateLater
    }

    private func isLocal(_ url: URL?) -> Bool {
        guard let url = url, let owner = ownerURL else { return false }
        return url.scheme == "http" && url.host == owner.host && url.port == owner.port
            && url.user == nil && url.password == nil
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        decisionHandler(action.targetFrame?.isMainFrame == true && isLocal(action.request.url)
                        && action.request.url?.path == "/" ? .allow : .cancel)
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse,
                 decisionHandler: @escaping (WKNavigationResponsePolicy) -> Void) {
        decisionHandler(response.isForMainFrame && isLocal(response.response.url)
                        && response.response.url?.path == "/" && response.canShowMIMEType ? .allow : .cancel)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        fail("Could not open the local client interface.")
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        fail("The local client interface failed to load.")
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        guard !quitting, !failed, let url = ownerURL else { return }
        webView.load(URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData))
    }

    // Existing UI confirmations remain explicit owner decisions. Do not
    // silently approve because the page is running inside a native window.
    func webView(_ webView: WKWebView, runJavaScriptConfirmPanelWithMessage message: String,
                 initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping (Bool) -> Void) {
        guard !quitting, !failed, frame.isMainFrame, isLocal(frame.request.url) else {
            completionHandler(false); return
        }
        let alert = NSAlert()
        alert.messageText = message
        alert.addButton(withTitle: "Confirm")
        alert.addButton(withTitle: "Cancel")
        alert.beginSheetModal(for: window) { response in
            completionHandler(response == .alertFirstButtonReturn && !self.quitting)
        }
    }
}

let app = NSApplication.shared
let delegate = ClientApp()
app.delegate = delegate
app.setActivationPolicy(.regular)
app.run()
