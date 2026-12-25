// SPDX-License-Identifier: Apache-2.0

import AppKit
import Darwin
import SwiftUI
import ServiceManagement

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
            MenuBarStatusLabel()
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
        guard let path = MacLaunchPlan.libraryArgument(CommandLine.arguments) else { return nil }
        return URL(fileURLWithPath: path, isDirectory: true)
    }

    /// The launch argument wins. Otherwise the folder saved in the data folder.
    static func libraryURL(arguments: [String], saved: URL?) -> URL? {
        if let path = MacLaunchPlan.libraryArgument(arguments) {
            return URL(fileURLWithPath: path, isDirectory: true)
        }
        return saved
    }
}

struct MenuBarStatusLabel: View {
    @Environment(\.openWindow) private var openWindow

    var body: some View {
            Image(systemName: "photo.on.rectangle")
            .onAppear {
                AlbumenAppDelegate.current?.noteOpenWindow {
                    openWindow(id: "library")
                }
            }
            .task {
                AlbumenAppDelegate.current?.noteOpenWindow {
                    openWindow(id: "library")
                }
            }
    }
}

struct MenuBarLibraryMenu: View {
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        let stay = (try? AlbumenDataFolder.root()).map { LanAvailability.stayAvailable(in: $0) } ?? true
        Button("Open Albumen") {
            if let root = try? AlbumenDataFolder.root() {
                WindowDismissal.save(dismissed: false, directory: root)
            }
            openWindow(id: "library")
        }
        Text(LanAvailability.menuLine(stayAvailable: stay))
        Divider()
        Button(LoginItem.isEnabled ? "Don't Open Albumen at Login" : "Open Albumen at Login") {
            LoginItem.setEnabled(!LoginItem.isEnabled)
        }
        Divider()
        Button("Quit Albumen") { NSApp.terminate(nil) }
    }
}

/// A login item is only offered. It stays off until the person turns it on.
enum LoginItem {
    static var isEnabled: Bool {
        SMAppService.mainApp.status == .enabled
    }

    static func setEnabled(_ on: Bool) {
        do {
            if on {
                try SMAppService.mainApp.register()
            } else {
                try SMAppService.mainApp.unregister()
            }
        } catch {
            ActivityLog.append(level: "error", message: "login item could not be changed")
        }
    }
}

final class AlbumenAppDelegate: NSObject, NSApplicationDelegate {
    static weak var current: AlbumenAppDelegate?

    private var openLibraryWindow: (() -> Void)?
    private var pendingOpen = false

    override init() {
        super.init()
        Self.current = self
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        Self.current = self
        let library = AlbumenMacApp.libraryURL(arguments: CommandLine.arguments, saved: LibraryBookmark.restore())
        let stay = (try? AlbumenDataFolder.root()).map { LanAvailability.stayAvailable(in: $0) } ?? true
        let dismissed = stay && ((try? AlbumenDataFolder.root()).map { WindowDismissal.isDismissed(in: $0) } ?? false)
        let decision = MacLaunchPlan.decide(
            hasLibrary: library != nil,
            windowVisible: Self.hasLibraryWindow(),
            userClosedWindow: dismissed
        )
        if decision.startServer, let library {
            let folder = library
            Task { @MainActor in
                LanHost.shared.start(library: folder)
            }
        }
        if decision.openWindow {
            showLibraryWindow()
        }
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if flag && Self.hasLibraryWindow() {
            return true
        }
        if let root = try? AlbumenDataFolder.root() {
            WindowDismissal.save(dismissed: false, directory: root)
        }
        showLibraryWindow()
        return true
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        let stay = (try? AlbumenDataFolder.root()).map { LanAvailability.stayAvailable(in: $0) } ?? true
        if let root = try? AlbumenDataFolder.root() {
            // Staying running remembers the closed window. Quitting opens it next time.
            WindowDismissal.save(dismissed: stay, directory: root)
        }
        return WindowClose.terminatesApp(stayAvailable: stay)
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        LanHost.shared.noteAppStopping()
        HeldProcesses.stopAll()
        return .terminateNow
    }

    func applicationWillTerminate(_ notification: Notification) {
        LanHost.shared.noteAppStopping()
        HeldProcesses.stopAll()
    }

    /// The menu bar records how to open the library window. A launch that
    /// asked for the window uses that as soon as it is available.
    func noteOpenWindow(_ action: @escaping () -> Void) {
        openLibraryWindow = action
        guard pendingOpen else { return }
        pendingOpen = false
        action()
    }

    private func showLibraryWindow() {
        if let openLibraryWindow {
            openLibraryWindow()
            return
        }
        pendingOpen = true
    }

    private static func hasLibraryWindow() -> Bool {
        NSApp.windows.contains { window in
            !isStatusBar(window) && (window.isVisible || window.isMiniaturized)
        }
    }

    private static func isStatusBar(_ window: NSWindow) -> Bool {
        if window.level == .statusBar {
            return true
        }
        return String(describing: type(of: window)).contains("StatusBar")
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
    private var starting = false

    func start(library: URL) {
        // A window that opens after launch calls this again. The server
        // already running for this folder stays the one process.
        if library.path == current && (starting || HeldProcesses.lanIsRunning()) {
            return
        }
        guard let binary = Bundle.main.url(forAuxiliaryExecutable: "albumen-mcp"),
              FileManager.default.isExecutableFile(atPath: binary.path),
              let data = try? AlbumenDataFolder.root()
        else {
            ActivityLog.append(level: "error", message: "lan server did not start")
            return
        }
        starting = true
        current = library.path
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
            starting = false
            if current == library.path {
                HeldProcesses.stopLan()
                current = ""
            }
            return
        }
        HeldProcesses.trackLan(proc, input: input)
        starting = false
        startedAt = Date()
        ActivityLog.append(level: "info", message: "lan server started")
        let libraryURL = library
        proc.terminationHandler = { _ in
            Task { @MainActor in
                LanHost.shared.lanStopped(library: libraryURL)
            }
        }
    }

    private var restartAttempt = 0
    private var stopping = false
    private var startedAt = Date.distantPast

    /// Quitting stops the library server on purpose, so it is not started again.
    func noteAppStopping() {
        stopping = true
    }

    /// Called when the library server process ends. While this Mac is the
    /// archive, start it again unless the app stopped it on purpose.
    func lanStopped(library: URL) {
        guard !stopping, current == library.path, !HeldProcesses.lanIsRunning() else { return }
        // A server that ran for a while and then stopped starts the backoff over.
        if Date().timeIntervalSince(startedAt) > 60 { restartAttempt = 0 }
        let roles = (try? AlbumenDataFolder.root()).map {
            DeviceRoleStore.loadProfile(directory: $0, fallback: .macLibrary).roles
        } ?? .macLibrary
        guard ArchiveServerPolicy.shouldRestart(roles: roles, stoppedOnPurpose: stopping) else { return }
        restartAttempt += 1
        let delay = ArchiveServerPolicy.restartDelay(attempt: restartAttempt)
        ActivityLog.append(level: "info", message: "lan server stopped; starting it again")
        Task { @MainActor in
            try? await Task.sleep(nanoseconds: UInt64(delay * 1_000_000_000))
            guard !self.stopping, !HeldProcesses.lanIsRunning() else { return }
            self.current = ""
            self.start(library: library)
        }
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
