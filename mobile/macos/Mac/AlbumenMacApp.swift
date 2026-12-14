// SPDX-License-Identifier: Apache-2.0

import AppKit
import Darwin
import SwiftUI

@main
struct AlbumenMacApp: App {
    @NSApplicationDelegateAdaptor(AlbumenAppDelegate.self) private var appDelegate
    @StateObject private var model = LibraryModel()

    var body: some Scene {
        WindowGroup(id: "library") {
            LibraryScreen(model: model, chooseFolder: chooseFolder, chooseLibrary: nil)
                .frame(minWidth: 960, minHeight: 640)
                .task {
                    if let chosen = launchLibrary() {
                        await model.openFolder(chosen)
                    } else if let saved = LibraryBookmark.restore() {
                        await model.openFolder(saved)
                    } else {
                        AgentHost.shared.start(library: nil)
                    }
                }
        }
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("Choose Folder…") { chooseFolder() }
                    .keyboardShortcut("o", modifiers: [.command])
                Button("Rescan") { Task { await model.rescan() } }
                    .keyboardShortcut("r", modifiers: [.command])
                    .disabled(model.sourceLabel.isEmpty || model.busy)
            }
            CommandGroup(replacing: .appSettings) {
                Button("Settings…") { SettingsRequest.shared.open() }
                    .keyboardShortcut(",", modifiers: [.command])
            }
        }

        MenuBarExtra {
            MenuBarLibraryMenu()
        } label: {
            Image(systemName: "photo.on.rectangle")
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

struct MenuBarLibraryMenu: View {
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        let stay = (try? AlbumenDataFolder.root()).map { LanAvailability.stayAvailable(in: $0) } ?? true
        Button("Open Albumen") { openWindow(id: "library") }
        Text(LanAvailability.menuLine(stayAvailable: stay))
        Divider()
        Button("Quit Albumen") { NSApp.terminate(nil) }
    }
}

final class AlbumenAppDelegate: NSObject, NSApplicationDelegate {
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        let stay = (try? AlbumenDataFolder.root()).map { LanAvailability.stayAvailable(in: $0) } ?? true
        return WindowClose.terminatesApp(stayAvailable: stay)
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        HeldProcesses.stopAll()
        return .terminateNow
    }

    func applicationWillTerminate(_ notification: Notification) {
        HeldProcesses.stopAll()
    }
}

/// Starts the bundled `albumen-mcp` on stdio for agents. The iPhone library
/// server is a separate process and listens on the local network.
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

/// Serves the open folder to a paired iPhone. The process stops when the
/// folder changes and when the app quits. Closing the window leaves it
/// running while the library connection is set to stay available.
@MainActor
final class LanHost {
    static let shared = LanHost()
    private var current = ""

    func start(library: URL) {
        if library.path == current, HeldProcesses.lanIsRunning() {
            return
        }
        guard let binary = Bundle.main.url(forAuxiliaryExecutable: "albumen-mcp"),
              FileManager.default.isExecutableFile(atPath: binary.path),
              let data = try? AlbumenDataFolder.root()
        else {
            ActivityLog.append(level: "error", message: "lan server did not start")
            if library.path != current {
                HeldProcesses.stopLan()
                current = ""
            }
            return
        }
        let proc = Process()
        proc.executableURL = binary
        proc.arguments = McpArguments.serveLan(library: library.path)
        var env = ProcessInfo.processInfo.environment
        env["ALBUMEN_HOME"] = data.path
        env["ALBUMEN_GEO_BACKFILL"] = "1"
        proc.environment = env
        let input = Pipe()
        proc.standardInput = input
        proc.standardOutput = FileHandle.nullDevice
        proc.standardError = FileHandle.nullDevice
        do {
            try proc.run()
        } catch {
            ActivityLog.append(level: "error", message: "lan server did not start")
            if library.path != current {
                HeldProcesses.stopLan()
                current = ""
            }
            return
        }
        current = library.path
        HeldProcesses.trackLan(proc, input: input)
        ActivityLog.append(level: "info", message: "lan server started")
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
