import AppKit
import Foundation

// Same trust model as the Windows archive updater: the fixed GitHub main
// branch is executable source. Only a native owner confirmation can build it.
final class SourceUpdater {
    private let installed = Bundle.main.bundleURL
    private let current = Bundle.main.object(forInfoDictionaryKey: "LyraSourceRevision") as? String ?? ""
    private let prepared: (URL, String) -> Void
    private var checking = false
    private var builder: Process?
    private var presentingResult = false
    private var lastOffered: String?
    var building: Bool { builder != nil || presentingResult }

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

    func check(manual: Bool) {
        guard !checking, !building else { return }
        checking = true
        var request = URLRequest(url: URL(string: "https://api.github.com/repos/nevrozza/lyra-ai/commits/main")!)
        request.timeoutInterval = 15
        request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
        request.setValue("Lyra-Client", forHTTPHeaderField: "User-Agent")
        URLSession.shared.dataTask(with: request) { [weak self] data, response, _ in
            var revision: String?
            if let http = response as? HTTPURLResponse, http.statusCode == 200,
               http.url?.scheme == "https", http.url?.host == "api.github.com",
               let data = data, data.count <= 1024 * 1024,
               let json = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
               let sha = json["sha"] as? String, Self.valid(sha) {
                revision = sha
            }
            DispatchQueue.main.async {
                guard let self = self else { return }
                defer { self.checking = false }
                guard let revision = revision else {
                    if manual { self.alert("Update check failed", "GitHub is unavailable. The installed client is unchanged.") }
                    return
                }
                if revision == self.current {
                    if manual { self.alert("Lyra Client is up to date", "Installed revision: " + String(revision.prefix(12))) }
                    return
                }
                if !manual && self.lastOffered == revision { return }
                self.lastOffered = revision
                NSApp.activate(ignoringOtherApps: true)
                let confirm = NSAlert()
                confirm.messageText = "New Lyra Client revision available"
                confirm.informativeText = "GitHub main: " + String(revision.prefix(12))
                    + "\nDownload and compile the source on this Mac? The installed version stays in use until the build succeeds. Rust and Apple developer tools are required."
                confirm.addButton(withTitle: "Build Update")
                confirm.addButton(withTitle: "Later")
                if confirm.runModal() == .alertFirstButtonReturn { self.build(revision) }
            }
        }.resume()
    }

    private static func valid(_ sha: String) -> Bool {
        sha.utf8.count == 40 && sha.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
    }

    private func build(_ revision: String) {
        guard !building, Self.valid(revision) else { return }
        // Build beside the installed app so final directory moves are on
        // the same volume. Do not request elevated permissions.
        let parent = installed.deletingLastPathComponent()
        let stage = parent.appendingPathComponent(".lyra-update-" + UUID().uuidString, isDirectory: true)
        let fm = FileManager.default
        do {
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
                    self.presentingResult = true
                    self.builder = nil
                    defer { self.presentingResult = false }
                    let candidate = stage.appendingPathComponent("Lyra Client.app")
                    if finished.terminationStatus != 0 || !Self.matches(candidate, revision: revision) {
                        self.alert("Update build failed", "The installed app is unchanged. Build log: " + log.path)
                        // Keep only the diagnostic log on failure, not a
                        // partially built application or source checkout.
                        try? fm.removeItem(at: candidate)
                        return
                    }
                    NSApp.activate(ignoringOtherApps: true)
                    let confirm = NSAlert()
                    confirm.messageText = "Update built successfully"
                    confirm.informativeText = "Finish your current Codex work before restarting. Projects, pairing and MCP settings are kept."
                    confirm.addButton(withTitle: "Install and Restart")
                    confirm.addButton(withTitle: "Discard")
                    if confirm.runModal() == .alertFirstButtonReturn {
                        // Release the update guard only after the modal result
                        // is settled so the explicit restart can terminate.
                        self.presentingResult = false
                        self.prepared(stage, revision)
                    } else { try? fm.removeItem(at: stage) }
                }
            }
            builder = process
            try process.run()
        } catch {
            builder = nil
            try? fm.removeItem(at: stage)
            alert("Could not start update", "Install the app in a writable Applications directory and make sure Rust and Apple developer tools are installed. " + error.localizedDescription)
        }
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
