// SPDX-License-Identifier: Apache-2.0

import AppKit
import Darwin
import SwiftUI

@main
struct AlbumenMacApp: App {
    @StateObject private var model = LibraryModel()

    var body: some Scene {
        WindowGroup {
            LibraryScreen(model: model, chooseFolder: chooseFolder, chooseLibrary: nil)
                .frame(minWidth: 960, minHeight: 640)
                .task {
                    await model.restoreFolder()
                    AgentHost.shared.start(library: LibraryBookmark.restore())
                }
        }
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("Choose Folder…") { chooseFolder() }
                    .keyboardShortcut("o", modifiers: [.command])
            }
        }
    }

    private func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = false
        panel.prompt = "Choose"
        panel.message = "Albumen only reads this folder."
        guard panel.runModal() == .OK, let url = panel.url else { return }
        Task {
            await model.openFolder(url)
            AgentHost.shared.start(library: url)
        }
    }
}

/// Starts the bundled `albumen-mcp` on stdio, or leaves an already-running
/// server attached to this data folder. There is no TCP listener.
@MainActor
final class AgentHost {
    static let shared = AgentHost()
    private var process: Process?
    private let blocked = ["person_confirm", "person_set_birthdate", "person_propagate"]

    func start(library: URL?) {
        guard let data = try? AlbumenDataFolder.root() else {
            AgentConfig.shared.fail("Albumen could not open its data folder.")
            return
        }
        guard let binary = bundledBinary() else {
            let message = "albumen-mcp is not inside this app. Rebuild with scripts/build-apple.sh."
            AgentConfig.shared.fail(message)
            appendActivity(data: data, level: "error", message: "bundled albumen-mcp is missing")
            return
        }
        guard let library else {
            AgentConfig.shared.status = "Choose a folder first."
            AgentConfig.shared.snippet = ""
            return
        }
        let libraryPath = library.path
        if libraryPath.isEmpty {
            AgentConfig.shared.status = "Choose a folder first."
            AgentConfig.shared.snippet = ""
            return
        }
        if let pid = runningPid(in: data) {
            appendActivity(data: data, level: "info", message: "attached")
            writeConfig(data: data, library: libraryPath, command: binary.path, attached: true, pid: pid)
            return
        }
        let proc = Process()
        proc.executableURL = binary
        proc.arguments = ["--library", libraryPath]
        var env = ProcessInfo.processInfo.environment
        env["ALBUMEN_HOME"] = data.path
        proc.environment = env
        proc.standardInput = Pipe()
        proc.standardOutput = Pipe()
        proc.standardError = Pipe()
        do {
            try proc.run()
        } catch {
            let message = "albumen-mcp did not start: \(error.localizedDescription)"
            AgentConfig.shared.fail(message)
            appendActivity(data: data, level: "error", message: "start failed")
            return
        }
        process = proc
        let pid = proc.processIdentifier
        try? "\(pid)\n".write(to: data.appendingPathComponent("mcp.pid"), atomically: true, encoding: .utf8)
        appendActivity(data: data, level: "info", message: "started")
        writeConfig(data: data, library: libraryPath, command: binary.path, attached: false, pid: pid)
    }

    /// The app does not send the confirm tier.
    func call(tool: String) throws {
        if blocked.contains(tool) {
            throw AlbumenDataFolder.Failure.unavailable
        }
    }

    private func bundledBinary() -> URL? {
        guard let bundled = Bundle.main.url(forAuxiliaryExecutable: "albumen-mcp") else { return nil }
        guard FileManager.default.isExecutableFile(atPath: bundled.path) else { return nil }
        return bundled
    }

    private func runningPid(in data: URL) -> Int32? {
        let file = data.appendingPathComponent("mcp.pid")
        guard let text = try? String(contentsOf: file, encoding: .utf8),
              let pid = Int32(text.trimmingCharacters(in: .whitespacesAndNewlines)),
              pid > 0,
              kill(pid, 0) == 0
        else { return nil }
        return pid
    }

    private func writeConfig(data: URL, library: String, command: String, attached: Bool, pid: Int32) {
        let snippet = """
        {
          "mcpServers": {
            "albumen": {
              "command": "\(command)",
              "args": ["--library", "\(library)"],
              "env": { "ALBUMEN_HOME": "\(data.path)" }
            }
          }
        }
        """
        let record: [String: Any] = [
            "transport": "stdio",
            "attached": attached,
            "pid": pid,
            "snippet": snippet,
        ]
        if let bytes = try? JSONSerialization.data(withJSONObject: record, options: [.prettyPrinted]) {
            try? bytes.write(to: data.appendingPathComponent("mcp.json"))
        }
        AgentConfig.shared.snippet = snippet
        AgentConfig.shared.status = attached
            ? "Attached to the server already running for this data folder."
            : "This app started albumen-mcp on stdio. It is not listening on a port."
    }

    private func appendActivity(data: URL, level: String, message: String) {
        let dir = data.appendingPathComponent("diagnostics", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let file = dir.appendingPathComponent("activity.jsonl")
        if let attrs = try? FileManager.default.attributesOfItem(atPath: file.path),
           let size = attrs[.size] as? UInt64,
           size > 256 * 1024 {
            let backup = dir.appendingPathComponent("activity.jsonl.1")
            if FileManager.default.fileExists(atPath: backup.path) {
                _ = try? FileManager.default.replaceItemAt(backup, withItemAt: file)
            } else {
                try? FileManager.default.moveItem(at: file, to: backup)
            }
        }
        let stamp = ISO8601DateFormatter().string(from: Date())
        let line = "{\"at\":\"\(stamp)\",\"level\":\"\(level)\",\"job\":\"mcp\",\"message\":\"\(message)\"}\n"
        guard let bytes = line.data(using: .utf8) else { return }
        if FileManager.default.fileExists(atPath: file.path),
           let handle = try? FileHandle(forWritingTo: file) {
            defer { try? handle.close() }
            handle.seekToEndOfFile()
            try? handle.write(contentsOf: bytes)
            return
        }
        try? bytes.write(to: file)
    }
}

@MainActor
final class AgentConfig: ObservableObject {
    static let shared = AgentConfig()
    @Published var snippet = ""
    @Published var status = "Albumen is preparing the local server."

    func fail(_ message: String) {
        status = message
        snippet = ""
    }
}
