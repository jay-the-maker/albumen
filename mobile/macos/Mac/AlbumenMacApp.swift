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
final class AgentHost {
    static let shared = AgentHost()
    private var process: Process?
    private let blocked = ["person_confirm", "person_set_birthdate", "person_propagate"]

    func start(library: URL?) {
        guard let data = try? AlbumenDataFolder.root() else { return }
        let libraryPath = library?.path ?? ""
        if let pid = runningPid(in: data) {
            writeConfig(data: data, library: libraryPath, command: "albumen-mcp", attached: true, pid: pid)
            return
        }
        let binary = resolveBinary()
        let proc = Process()
        proc.executableURL = binary
        var args = ["--library"]
        if !libraryPath.isEmpty {
            args.append(libraryPath)
        } else if let fallback = library {
            args.append(fallback.path)
        }
        if args.count < 2 {
            writeConfig(data: data, library: libraryPath, command: binary.path, attached: false, pid: nil)
            return
        }
        proc.arguments = args
        var env = ProcessInfo.processInfo.environment
        env["ALBUMEN_HOME"] = data.path
        proc.environment = env
        proc.standardInput = Pipe()
        proc.standardOutput = Pipe()
        proc.standardError = Pipe()
        guard (try? proc.run()) != nil else {
            writeConfig(data: data, library: libraryPath, command: binary.path, attached: false, pid: nil)
            return
        }
        process = proc
        let pid = proc.processIdentifier
        try? "\(pid)\n".write(to: data.appendingPathComponent("mcp.pid"), atomically: true, encoding: .utf8)
        writeConfig(data: data, library: libraryPath, command: binary.path, attached: false, pid: pid)
    }

    /// The app does not send the confirm tier.
    func call(tool: String) throws {
        if blocked.contains(tool) {
            throw AlbumenDataFolder.Failure.unavailable
        }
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

    private func resolveBinary() -> URL {
        if let bundled = Bundle.main.url(forAuxiliaryExecutable: "albumen-mcp") {
            return bundled
        }
        return URL(fileURLWithPath: "/usr/local/bin/albumen-mcp")
    }

    private func writeConfig(data: URL, library: String, command: String, attached: Bool, pid: Int32?) {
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
            "pid": pid ?? 0,
            "snippet": snippet,
        ]
        if let bytes = try? JSONSerialization.data(withJSONObject: record, options: [.prettyPrinted]) {
            try? bytes.write(to: data.appendingPathComponent("mcp.json"))
        }
        AgentConfig.snippet = snippet
        AgentConfig.status = attached
            ? "Attached to the server already running for this data folder."
            : "This app started albumen-mcp on stdio. It is not listening on a port."
    }
}

enum AgentConfig {
    static var snippet = ""
    static var status = "Albumen is preparing the local server."
}
