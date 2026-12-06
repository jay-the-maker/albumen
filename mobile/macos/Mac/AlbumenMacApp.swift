// SPDX-License-Identifier: Apache-2.0

import AppKit
import Darwin
import SwiftUI

@main
struct AlbumenMacApp: App {
    @NSApplicationDelegateAdaptor(AlbumenAppDelegate.self) private var appDelegate
    @StateObject private var model = LibraryModel()

    var body: some Scene {
        WindowGroup {
            LibraryScreen(model: model, chooseFolder: chooseFolder, chooseLibrary: nil)
                .frame(minWidth: 960, minHeight: 640)
                .task { await launch() }
        }
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("Choose Folder…") { chooseFolder() }
                    .keyboardShortcut("o", modifiers: [.command])
            }
        }
        Settings {
            LibrarySettings(model: model, chooseFolder: chooseFolder)
        }
    }

    /// Opens a saved folder, or asks once when nothing is saved.
    ///
    /// The choice is `paths.json` in the data folder. A later launch and an
    /// update read that record and do not ask again. Settings replaces it.
    /// A data folder inside the photo folder is refused before it is created.
    private func launch() async {
        let data: URL
        do {
            data = try AlbumenDataFolder.resolvedDataURL()
        } catch {
            model.status = AlbumenDataFolder.Failure.unavailable.localizedDescription
                ?? "Albumen could not open its data folder."
            return
        }
        if let chosen = launchLibrary() {
            await model.openFolder(chosen)
            return
        }
        switch LibraryPaths.launchStep(dataDirectory: data) {
        case let .open(path):
            let url = URL(fileURLWithPath: path, isDirectory: true)
            guard !AlbumenDataFolder.isInside(library: url, data: data) else {
                model.status = AlbumenDataFolder.Failure.insideLibrary.localizedDescription
                    ?? "That folder contains Albumen's data folder. Choose the folder that holds the photos."
                return
            }
            await model.openFolder(url)
        case let .missing(path):
            model.status = "The saved folder is not there. Choose it again."
            let saved = URL(fileURLWithPath: path, isDirectory: true)
            guard !AlbumenDataFolder.isInside(library: saved, data: data) else { return }
            ActivityLog.append(level: "error", message: "saved library folder is missing")
            AgentHost.shared.start(library: nil)
        case let .unreadable(reason):
            model.status = "Albumen could not read the saved folder. \(reason)"
        case .ask:
            model.status = "Choose a folder of photos. Albumen only reads it."
            await Task.yield()
            chooseFolder()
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
        Task { await model.openFolder(url) }
    }

    /// `--library <path>` from launch or from an agent. An empty value is ignored.
    private func launchLibrary() -> URL? {
        let args = CommandLine.arguments
        guard let index = args.firstIndex(of: "--library"), index + 1 < args.count else { return nil }
        let path = args[index + 1]
        guard !path.isEmpty, !path.hasPrefix("-") else { return nil }
        return URL(fileURLWithPath: path, isDirectory: true)
    }
}

final class AlbumenAppDelegate: NSObject, NSApplicationDelegate {
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        HeldProcesses.stopAll()
        return .terminateNow
    }

    func applicationWillTerminate(_ notification: Notification) {
        HeldProcesses.stopAll()
    }
}

/// Starts the bundled `albumen-mcp` on stdio, or leaves an already-running
/// server attached to this data folder. There is no TCP listener.
@MainActor
final class AgentHost {
    static let shared = AgentHost()
    private let blocked = ["person_confirm", "person_set_birthdate", "person_propagate"]

    func start(library: URL?) {
        guard let data = try? AlbumenDataFolder.root() else {
            AgentConfig.shared.fail("Albumen could not open its data folder.")
            return
        }
        guard let binary = bundledBinary() else {
            let message = "albumen-mcp is not inside this app. Rebuild with scripts/build-apple.sh."
            AgentConfig.shared.fail(message)
            ActivityLog.append(level: "error", message: "bundled albumen-mcp is missing")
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
        let pidFile = data.appendingPathComponent("mcp.pid").path
        if let pid = runningPid(in: data) {
            ActivityLog.append(level: "info", message: "attached")
            HeldProcesses.noteAttachedServer(pid: pid, pidFile: pidFile)
            writeConfig(data: data, library: libraryPath, command: binary.path, attached: true, pid: pid)
            return
        }
        let proc = Process()
        proc.executableURL = binary
        proc.arguments = ["--library", libraryPath]
        var env = ProcessInfo.processInfo.environment
        // The folder `root()` resolved, including an `ALBUMEN_HOME` override.
        env["ALBUMEN_HOME"] = data.path
        proc.environment = env
        let input = Pipe()
        proc.standardInput = input
        proc.standardOutput = Pipe()
        proc.standardError = Pipe()
        do {
            try proc.run()
        } catch {
            let message = "albumen-mcp did not start: \(error.localizedDescription)"
            AgentConfig.shared.fail(message)
            ActivityLog.append(level: "error", message: "start failed")
            return
        }
        let pid = proc.processIdentifier
        HeldProcesses.trackServer(proc, input: input, pidFile: pidFile)
        try? "\(pid)\n".write(to: data.appendingPathComponent("mcp.pid"), atomically: true, encoding: .utf8)
        ActivityLog.append(level: "info", message: "started")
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

/// Settings is where the remembered photo folder changes.
struct LibrarySettings: View {
    @ObservedObject var model: LibraryModel
    let chooseFolder: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Library")
                .font(.headline)
                .foregroundStyle(AlbumenTheme.ink)
            Text("Albumen reads this folder. The choice stays in Albumen's data folder until it is changed here.")
                .foregroundStyle(AlbumenTheme.mute)
                .fixedSize(horizontal: false, vertical: true)
            Text(model.sourceLabel.isEmpty ? "No folder yet." : model.sourceLabel)
                .font(.system(.body, design: .monospaced))
                .foregroundStyle(AlbumenTheme.ink)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
            Button("Choose folder", action: chooseFolder)
                .buttonStyle(FlatButtonStyle())
            Text("Read only. Albumen keeps its own files in its data folder.")
                .font(.caption)
                .foregroundStyle(AlbumenTheme.mute)
        }
        .padding(24)
        .frame(width: 480, alignment: .leading)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(AlbumenTheme.canvas)
    }
}
