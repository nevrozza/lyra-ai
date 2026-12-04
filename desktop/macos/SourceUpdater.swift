import AppKit
import Foundation

// Same trust model as the Windows archive updater: the fixed GitHub main
// branch is executable source. Build once before the local client starts,
// or after a deliberate native menu action; never from a running timer.
final class SourceUpdater {
    private let installed = Bundle.main.bundleURL.resolvingSymlinksInPath()
    private let current = Bundle.main.object(forInfoDictionaryKey: "LyraSourceRevision") as? String ?? ""
    private let prepared: (URL, String) -> Void
    private var checking = false
    private var builder: Process?
    private var presentingResult = false
    private let progress = UpdateProgress()
    private var buildMonitor: Timer?

    func showProgress(_ stage: String) { progress.show(stage) }
    func hideProgress() { progress.close() }
    var building: Bool { builder != nil || presentingResult }
    var busy: Bool { checking || building }

    init(prepared: @escaping (URL, String) -> Void) {
        self.prepared = prepared
    }

    private func alert(_ title: String, _ detail: String) {
        NSApp.activate(ignoringOtherApps: true)
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = detail
        alert.runModal()
    }

    func checkAtStartup(continueWithoutUpdate: @escaping () -> Void) {
        check(startupFallback: continueWithoutUpdate)
    }

    func checkManually() {
        check(startupFallback: nil)
    }

    private func check(startupFallback: (() -> Void)?) {
        let manual = startupFallback == nil
        guard !checking else { return }
        guard !building else {
            if manual && !presentingResult { alert("Update in progress", "The update is being built. The installed client remains running.") }
            return
        }
        checking = true
        var request = URLRequest(url: URL(string: "https://api.github.com/repos/nevrozza/lyra-ai/git/ref/heads/main")!)
        request.timeoutInterval = 15
        request.cachePolicy = .reloadIgnoringLocalCacheData
        request.setValue("no-cache", forHTTPHeaderField: "Cache-Control")
        request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
        request.setValue("Lyra-Client", forHTTPHeaderField: "User-Agent")
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = 15
        configuration.timeoutIntervalForResource = 20
        configuration.urlCache = nil
        let session = URLSession(configuration: configuration)
        session.dataTask(with: request) { [weak self] data, response, error in
            defer { session.finishTasksAndInvalidate() }
            var revision: String?
            var diagnostic = error?.localizedDescription ?? "Invalid GitHub response"
            if let http = response as? HTTPURLResponse {
                diagnostic = "GitHub API HTTP " + String(http.statusCode)
                if http.statusCode == 200,
                   http.url?.scheme == "https", http.url?.host == "api.github.com",
                   let data = data, data.count <= 64 * 1024,
                   let json = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
                   json["ref"] as? String == "refs/heads/main",
                   let object = json["object"] as? [String: Any],
                   object["type"] as? String == "commit",
                   let sha = object["sha"] as? String, Self.valid(sha) {
                    revision = sha
                }
            }
            // The public GitHub API has a shared unauthenticated rate limit.
            // Git's HTTPS ref lookup uses a different endpoint and does not
            // require a personal access token or a local checkout.
            if revision == nil {
                do { revision = try Self.gitRevision() }
                catch { diagnostic += "\nGit fallback: " + error.localizedDescription }
            }
            DispatchQueue.main.async {
                guard let self = self else { return }
                defer { self.checking = false }
                guard let revision = revision else {
                    if let fallback = startupFallback {
                        NSLog("Lyra startup update check failed: %@", diagnostic)
                        fallback()
                    } else { self.alert("Update check failed", diagnostic + "\nThe installed client is unchanged.") }
                    return
                }
                if revision == self.current {
                    if let fallback = startupFallback { fallback() }
                    else { self.alert("Lyra Client is up to date", "Installed revision: " + String(revision.prefix(12))) }
                    return
                }
                if let fallback = startupFallback {
                    self.build(revision, startupFallback: fallback)
                    return
                }
                NSApp.activate(ignoringOtherApps: true)
                let confirm = NSAlert()
                confirm.messageText = "New Lyra Client revision available"
                let installedRevision = Self.valid(self.current) ? String(self.current.prefix(12)) : "local build"
                confirm.informativeText = "Installed: " + installedRevision + "\nGitHub main: " + String(revision.prefix(12))
                    + "\nFinish current work before updating. Lyra will build the new version, stop the local Client, install it and restart. Rust and Apple developer tools are required."
                confirm.addButton(withTitle: "Install Update")
                confirm.addButton(withTitle: "Later")
                if confirm.runModal() == .alertFirstButtonReturn { self.build(revision) }
            }
        }.resume()
    }

    private static func gitRevision() throws -> String {
        // Avoid triggering the Apple developer-tools installer on a Mac
        // without CLT: the fallback cannot build an update there anyway.
        let tools = Process()
        tools.executableURL = URL(fileURLWithPath: "/usr/bin/xcode-select")
        tools.arguments = ["-p"]
        tools.standardOutput = FileHandle.nullDevice
        tools.standardError = FileHandle.nullDevice
        try tools.run()
        tools.waitUntilExit()
        guard tools.terminationStatus == 0 else {
            throw NSError(domain: "LyraUpdate", code: 2, userInfo: [NSLocalizedDescriptionKey: "Apple Command Line Tools are missing (run xcode-select --install)."])
        }
        let process = Process()
        let output = Pipe()
        let completed = DispatchSemaphore(value: 0)
        process.executableURL = URL(fileURLWithPath: "/usr/bin/git")
        process.arguments = ["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=10",
                             "-c", "credential.helper=", "-c", "http.sslVerify=true",
                             "ls-remote", "--exit-code", "--refs",
                             "https://github.com/nevrozza/lyra-ai.git", "refs/heads/main"]
        var environment = ProcessInfo.processInfo.environment
        // Do not let a local repo, credential prompt, URL rewrite or TLS
        // override alter the fixed public update source.
        for key in Array(environment.keys) where key.hasPrefix("GIT_") {
            environment.removeValue(forKey: key)
        }
        environment["GIT_CONFIG_NOSYSTEM"] = "1"
        environment["GIT_CONFIG_GLOBAL"] = "/dev/null"
        environment["GIT_TERMINAL_PROMPT"] = "0"
        environment["GIT_ASKPASS"] = "/usr/bin/false"
        environment["GIT_ALLOW_PROTOCOL"] = "https"
        process.environment = environment
        process.currentDirectoryURL = URL(fileURLWithPath: "/", isDirectory: true)
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        process.terminationHandler = { _ in completed.signal() }
        try process.run()
        guard completed.wait(timeout: .now() + 20) == .success else {
            if process.isRunning { process.terminate() }
            throw NSError(domain: "LyraUpdate", code: 3, userInfo: [NSLocalizedDescriptionKey: "Git reference lookup timed out."])
        }
        guard process.terminationStatus == 0 else {
            throw NSError(domain: "LyraUpdate", code: 4, userInfo: [NSLocalizedDescriptionKey: "Git reference lookup failed (exit code " + String(process.terminationStatus) + ")."])
        }
        let bytes = output.fileHandleForReading.readDataToEndOfFile()
        let line = String(data: bytes, encoding: .utf8)?.trimmingCharacters(in: .newlines) ?? ""
        let fields = line.split(separator: "\t", omittingEmptySubsequences: false)
        guard fields.count == 2, fields[1] == "refs/heads/main", Self.valid(String(fields[0])) else {
            throw NSError(domain: "LyraUpdate", code: 5, userInfo: [NSLocalizedDescriptionKey: "Unexpected Git reference response."])
        }
        return String(fields[0])
    }

    private static func valid(_ sha: String) -> Bool {
        sha.utf8.count == 40 && sha.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
    }

    private func build(_ revision: String, startupFallback: (() -> Void)? = nil) {
        guard !building, Self.valid(revision) else { startupFallback?(); return }
        func cannotBuild(_ title: String, _ detail: String) {
            if let fallback = startupFallback {
                NSLog("%@: %@", title, detail)
                fallback()
            } else { alert(title, detail) }
        }
        // Build beside the installed app so final directory moves are on
        // the same volume. Do not request elevated permissions.
        let parent = installed.deletingLastPathComponent()
        let stage = parent.appendingPathComponent(".lyra-update-" + UUID().uuidString, isDirectory: true)
        let fm = FileManager.default
        do {
            guard fm.isWritableFile(atPath: parent.path) else {
                cannotBuild("Lyra Client cannot update here", "Move the entire portable Lyra Client folder to a writable owner-controlled directory, then reopen the app and check for updates.")
                return
            }
            guard installed.pathExtension == "app",
                  !((try installed.resourceValues(forKeys: [.isSymbolicLinkKey])).isSymbolicLink ?? true),
                  let script = Bundle.main.url(forResource: "update-source", withExtension: "sh")
            else { throw CocoaError(.fileWriteNoPermission) }
            try fm.createDirectory(at: stage, withIntermediateDirectories: false,
                                   attributes: [.posixPermissions: 0o700])
            let log = stage.appendingPathComponent("build.log")
            guard fm.createFile(atPath: log.path, contents: nil, attributes: [.posixPermissions: 0o600])
            else { throw CocoaError(.fileWriteUnknown) }
            let output = try FileHandle(forWritingTo: log)
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/bin/bash")
            process.arguments = [script.path, revision, stage.path]
            process.currentDirectoryURL = stage
            process.standardInput = FileHandle.nullDevice
            process.standardOutput = output
            process.standardError = output
            process.terminationHandler = { [weak self] finished in
                try? output.close()
                DispatchQueue.main.async {
                    guard let self = self else { return }
                    self.buildMonitor?.invalidate()
                    self.buildMonitor = nil
                    self.presentingResult = true
                    self.builder = nil
                    defer { self.presentingResult = false }
                    let candidate = stage.appendingPathComponent("Lyra Client.app")
                    if finished.terminationStatus != 0 || !Self.matches(candidate, revision: revision) {
                        // Keep only the diagnostic log on failure, not a
                        // partially built application or source checkout.
                        try? fm.removeItem(at: candidate)
                        self.hideProgress()
                        if let fallback = startupFallback {
                            NSLog("Lyra startup update build failed (%d). Build log: %@", finished.terminationStatus, log.path)
                            fallback()
                        } else { self.buildFailure(log: log, status: finished.terminationStatus) }
                        return
                    }
                    self.presentingResult = false
                    self.showProgress("Build verified · waiting for local Client to stop")
                    self.prepared(stage, revision)
                }
            }
            builder = process
            try process.run()
            showProgress("Preparing update…")
            let phaseFile = stage.appendingPathComponent("phase.txt")
            buildMonitor = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { [weak self] _ in
                guard let self = self, let text = try? String(contentsOf: phaseFile, encoding: .utf8), text.utf8.count < 256 else { return }
                self.showProgress(text.trimmingCharacters(in: .whitespacesAndNewlines))
            }
        } catch {
            builder = nil
            buildMonitor?.invalidate()
            buildMonitor = nil
            hideProgress()
            try? fm.removeItem(at: stage)
            cannotBuild("Could not start update", "Keep the app in its writable portable folder and make sure Rust and Apple developer tools are installed. " + error.localizedDescription)
        }
    }

    private func buildFailure(log: URL, status: Int32) {
        var tail = ""
        if let file = try? FileHandle(forReadingFrom: log) {
            defer { try? file.close() }
            if let end = try? file.seekToEnd() {
                try? file.seek(toOffset: end > 8192 ? end - 8192 : 0)
                if let bytes = try? file.read(upToCount: 8192) {
                    tail = String(decoding: bytes, as: UTF8.self)
                        .split(separator: "\n").suffix(10).joined(separator: "\n")
                    tail = String(tail.suffix(1400))
                }
            }
        }
        NSApp.activate(ignoringOtherApps: true)
        let failure = NSAlert()
        failure.messageText = "Update build failed"
        failure.informativeText = "The installed app is unchanged. "
            + (status == 0 ? "The built bundle did not pass validation." : "Build exit code: " + String(status))
            + (tail.isEmpty ? "" : "\n\n" + tail)
            + "\n\nBuild log: " + log.path
        failure.addButton(withTitle: "Open Build Log")
        failure.addButton(withTitle: "Close")
        if failure.runModal() == .alertFirstButtonReturn { NSWorkspace.shared.open(log) }
    }

    private static func matches(_ app: URL, revision: String) -> Bool {
        guard let values = try? app.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey]),
              values.isDirectory == true, values.isSymbolicLink == false,
              let bundle = Bundle(url: app) else { return false }
        return bundle.bundleIdentifier == "io.github.nevrozza.lyra-client"
            && (bundle.object(forInfoDictionaryKey: "LyraSourceRevision") as? String) == revision
            && FileManager.default.isExecutableFile(atPath: app.appendingPathComponent("Contents/MacOS/lyra-client").path)
    }

    // Keep the previous bundle only during the replacement transaction.
    // Once the new bundle is installed, discard this update's whole stage.
    // If restoration itself fails, preserve the only recovery copy.
    func install(stage: URL, revision: String) throws -> String? {
        let candidate = stage.appendingPathComponent("Lyra Client.app")
        let backup = stage.appendingPathComponent("Previous Lyra Client.app")
        let fm = FileManager.default
        guard Self.valid(revision), Self.matches(candidate, revision: revision) else {
            try? fm.removeItem(at: stage)
            throw CocoaError(.fileReadCorruptFile)
        }
        do {
            try fm.moveItem(at: installed, to: backup)
        } catch {
            // Do not discard a backup if the filesystem reports an
            // uncertain move outcome.
            if !fm.fileExists(atPath: backup.path) {
                try? fm.removeItem(at: stage)
            }
            throw error
        }
        do {
            try fm.moveItem(at: candidate, to: installed)
        } catch {
            do { try fm.moveItem(at: backup, to: installed) }
            catch {
                throw NSError(domain: "LyraUpdate", code: 1, userInfo: [NSLocalizedDescriptionKey: "Restore the previous app from " + backup.path])
            }
            try? fm.removeItem(at: stage)
            throw error
        }
        // Installation succeeded. A cleanup error must not be reported
        // as a failed replacement or trigger another update.
        do {
            try fm.removeItem(at: stage)
            return nil
        } catch {
            return "The update is installed, but temporary files could not be removed. Remove this folder manually: " + stage.path
        }
    }
}


// Non-modal native progress survives the transition from build to shutdown,
// replacement and restart. Show actual phases, not an invented percentage.
private final class UpdateProgress {
    private var panel: NSPanel?
    private var label: NSTextField?
    private var detail: NSTextField?
    private var timer: Timer?
    private var started = Date()
    private var stage = ""

    func show(_ next: String) {
        if panel == nil {
            started = Date()
            let window = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 440, height: 145),
                                 styleMask: [.titled], backing: .buffered, defer: false)
            window.title = "Updating Lyra Client"
            window.isFloatingPanel = true
            window.hidesOnDeactivate = false
            window.isReleasedWhenClosed = false
            let content = NSView(frame: NSRect(x: 0, y: 0, width: 440, height: 145))
            let spinner = NSProgressIndicator(frame: NSRect(x: 22, y: 94, width: 24, height: 24))
            spinner.style = .spinning
            spinner.controlSize = .regular
            spinner.startAnimation(nil)
            content.addSubview(spinner)
            let title = NSTextField(wrappingLabelWithString: "")
            title.frame = NSRect(x: 58, y: 71, width: 360, height: 56)
            title.font = .systemFont(ofSize: 14, weight: .semibold)
            content.addSubview(title)
            let subtitle = NSTextField(wrappingLabelWithString: "")
            subtitle.frame = NSRect(x: 22, y: 16, width: 396, height: 49)
            subtitle.textColor = .secondaryLabelColor
            content.addSubview(subtitle)
            window.contentView = content
            panel = window
            label = title
            detail = subtitle
            window.center()
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            let refreshTimer = Timer(timeInterval: 1, repeats: true) { [weak self] _ in self?.refresh() }
            RunLoop.main.add(refreshTimer, forMode: .common)
            timer = refreshTimer
        }
        if !next.isEmpty { stage = next }
        label?.stringValue = stage
        refresh()
    }

    private func refresh() {
        let seconds = max(0, Int(Date().timeIntervalSince(started)))
        var text = "Elapsed: \(seconds / 60)m \(seconds % 60)s"
        if stage.contains("stop") { text += "\nWaiting for active workspace sessions to drain safely." }
        detail?.stringValue = text
    }

    func close() {
        timer?.invalidate()
        timer = nil
        panel?.orderOut(nil)
        panel = nil
        label = nil
        detail = nil
    }
}
