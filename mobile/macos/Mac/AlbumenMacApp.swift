// SPDX-License-Identifier: Apache-2.0

import AppKit
import Darwin
import SwiftUI
import ServiceManagement

@main
struct AlbumenMacApp: App {
    @NSApplicationDelegateAdaptor(AlbumenAppDelegate.self) private var appDelegate
    @StateObject private var model = LibraryModel()
    @StateObject private var folderAccess = MacFolderAccess.shared

    var body: some Scene {
        WindowGroup(id: "library") {
            LibraryScreen(model: model, chooseFolder: chooseFolder, chooseLibrary: nil)
                .frame(minWidth: 960, minHeight: 640)
                .safeAreaInset(edge: .top, spacing: 0) {
                    if folderAccess.needsReselection {
                        HStack(spacing: 12) {
                            Image(systemName: "folder.badge.questionmark")
                            Text(LibraryBookmark.reselectionMessage)
                            Spacer()
                            Button("Choose folder…") { chooseFolder() }
                        }
                        .padding(12)
                        .background(.bar)
                    }
                }
                .task {
                    MacBrowseDrive.startIfRequested(model: model)
                    if let chosen = launchLibrary() {
                        await model.openFolder(chosen, startup: true)
                    } else if let saved = LibraryBookmark.restore() {
                        await model.openFolder(saved, startup: true, restoring: true)
                    } else {
                        AgentHost.shared.start(library: nil)
                        if LibraryBookmark.needsReselection {
                            model.status = LibraryBookmark.reselectionMessage
                        }
                    }
                    folderAccess.refresh()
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
            CommandGroup(after: .toolbar) {
                Button("Larger Thumbnails") { MacThumbnailSize.shared.larger() }
                    .keyboardShortcut("=", modifiers: .command)
                Button("Smaller Thumbnails") { MacThumbnailSize.shared.smaller() }
                    .keyboardShortcut("-", modifiers: .command)
                Button("Play Slideshow") { SlideshowRequest.shared.request() }
                    .keyboardShortcut("s", modifiers: [.command, .option])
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
        MacFolderAccess.shared.choose(model: model)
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

/// Albumen opens at login so the library stays available to paired devices
/// after a restart or an update. This is set once. If the person later turns
/// it off, that choice is kept.
enum LoginItem {
    static let decidedFile = "login-item-default"

    static var isEnabled: Bool {
        SMAppService.mainApp.status == .enabled
    }

    static func enableByDefaultIfNeeded() {
        guard let root = try? AlbumenDataFolder.root() else { return }
        let marker = root.appendingPathComponent(decidedFile)
        if FileManager.default.fileExists(atPath: marker.path) { return }
        let status = SMAppService.mainApp.status
        if status != .enabled && status != .requiresApproval {
            do {
                try SMAppService.mainApp.register()
            } catch {
                ActivityLog.append(level: "error", message: "login item could not be turned on")
                return
            }
        }
        try? Data("1\n".utf8).write(to: marker, options: .atomic)
    }

    static func setEnabled(_ on: Bool) {
        if let root = try? AlbumenDataFolder.root() {
            try? Data("1\n".utf8).write(to: root.appendingPathComponent(decidedFile), options: .atomic)
        }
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
        LoginItem.enableByDefaultIfNeeded()
        if let data = try? AlbumenDataFolder.root() {
            let missing = MacRoleFolders.shared.restore(directory: data, sandboxed: LibraryBookmark.isSandboxed)
            for kind in missing {
                ActivityLog.append(level: "warning", message: "saved " + kind.rawValue + " folder needs to be chosen again")
            }
        }
        let library = AlbumenMacApp.libraryURL(arguments: CommandLine.arguments, saved: LibraryBookmark.restore())
        let stay = (try? AlbumenDataFolder.root()).map { LanAvailability.stayAvailable(in: $0) } ?? true
        let dismissed = stay && !LibraryBookmark.needsReselection && ((try? AlbumenDataFolder.root()).map { WindowDismissal.isDismissed(in: $0) } ?? false)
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

@MainActor
final class MacFolderAccess: ObservableObject {
    static let shared = MacFolderAccess()
    @Published var needsReselection = false
    @Published var selectionFailure: String?
    @Published var initialized = false

    func refresh() {
        needsReselection = LibraryBookmark.needsReselection
        initialized = true
    }

    /// The one folder picker for the library Albumen reads.
    static func pickLibrary() -> URL? {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = false
        panel.prompt = "Choose"
        panel.message = "Choose the folder that holds your photos. Albumen only reads this folder."
        // Verification starts the panel in a synthetic folder. The person or
        // the UI test still grants access through the real Open panel.
        if let initial = ProcessInfo.processInfo.environment["ALBUMEN_PICKER_DIRECTORY"], !initial.isEmpty {
            panel.directoryURL = URL(fileURLWithPath: initial, isDirectory: true)
        }
        guard panel.runModal() == .OK else { return nil }
        return panel.url
    }

    func choose(model: LibraryModel) {
        guard let url = Self.pickLibrary() else { return }
        selectionFailure = nil
        Task {
            await model.openFolder(url)
            refresh()
        }
    }
}

struct MacLibraryFolderRow: View {
    @ObservedObject var model: LibraryModel
    @ObservedObject private var access = MacFolderAccess.shared

    init(model: LibraryModel) {
        self.model = model
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Photo folder")
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(AlbumenTheme.ink)
            if let library = LanHost.shared.library ?? model.selectedLibrary {
                Text(library.path)
                    .font(.caption.monospaced())
                    .foregroundStyle(AlbumenTheme.mute)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                Text("Albumen reads this folder and shares it with your paired devices.")
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                Button("Change photo folder…") { access.choose(model: model) }
                    .buttonStyle(.bordered)
                    .accessibilityIdentifier("settings-choose-photo-folder")
                PreviousDataImportRow()
            } else {
                Text("Choose the photos to browse here and on your iPhone. Albumen only reads this folder.")
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                Button("Choose photo folder…") { access.choose(model: model) }
                    .buttonStyle(.borderedProminent)
                    .accessibilityIdentifier("settings-choose-photo-folder")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// Offers to reuse previews and pairings from an earlier Albumen data folder.
struct PreviousDataImportRow: View {
    @State private var imported = (try? AlbumenDataFolder.root()).map { PreviousDataImport.alreadyImported(into: $0) } ?? false
    @State private var note: String?
    @State private var working = false

    var body: some View {
        if LibraryBookmark.isSandboxed && !imported {
            VStack(alignment: .leading, spacing: 4) {
                Button(working ? "Bringing in earlier previews…" : "Bring in earlier previews…") { choose() }
                    .buttonStyle(.bordered)
                    .disabled(working)
                    .accessibilityIdentifier("settings-import-earlier-previews")
                Text("If an earlier copy of Albumen already built previews, choose its data folder (usually Library/Application Support/albumen) to reuse them and its pairings. That folder is only read.")
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .fixedSize(horizontal: false, vertical: true)
                if let note {
                    Text(note)
                        .font(.caption)
                        .foregroundStyle(AlbumenTheme.ink)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityIdentifier("settings-import-earlier-previews-note")
                }
            }
            .padding(.top, 6)
        } else if let note {
            Text(note)
                .font(.caption)
                .foregroundStyle(AlbumenTheme.ink)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func choose() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.showsHiddenFiles = true
        panel.prompt = "Bring In"
        panel.message = "Choose the earlier Albumen data folder, usually Library/Application Support/albumen in your home folder. Albumen only reads it."
        // Inside the sandbox, Foundation's home is the container.
        let realHome: URL
        if let entry = getpwuid(getuid()), let dir = entry.pointee.pw_dir {
            realHome = URL(fileURLWithPath: String(cString: dir), isDirectory: true)
        } else {
            realHome = FileManager.default.homeDirectoryForCurrentUser
        }
        panel.directoryURL = realHome.appendingPathComponent("Library/Application Support", isDirectory: true)
        guard panel.runModal() == .OK, let url = panel.url else { return }
        working = true
        note = nil
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        do {
            let data = try AlbumenDataFolder.root()
            let library = LanHost.shared.library
            if library != nil { HeldProcesses.stopLan() }
            defer {
                if let library {
                    LanHost.shared.restartForFolderAccess()
                    _ = library
                }
            }
            let summary = try PreviousDataImport.run(from: url, into: data)
            imported = true
            note = "Brought in \(summary.previewRows) earlier previews and \(summary.pairedDevices) paired devices."
            ActivityLog.append(level: "info", message: "brought in earlier previews: \(summary.previewRows) rows, \(summary.pairedDevices) paired devices")
        } catch {
            note = error.localizedDescription
            ActivityLog.append(level: "error", message: "could not bring in earlier previews: " + error.localizedDescription)
        }
        working = false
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

    /// Inside the sandbox, Foundation's home directory is the app container.
    private func userHome() -> URL {
        if let entry = getpwuid(getuid()), let home = entry.pointee.pw_dir {
            return URL(fileURLWithPath: String(cString: home), isDirectory: true)
        }
        return FileManager.default.homeDirectoryForCurrentUser
    }

    private func writeConfig(data: URL, library: String, command: String, attached: Bool, pid: Int32) {
        var snippet = """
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
        let sandboxed = LibraryBookmark.isSandboxed
        if sandboxed {
            // Only Albumen can launch its inherited sandbox helper. External
            // agents use a standalone helper and a separate data folder.
            let home = userHome().appendingPathComponent("Library/Application Support/albumen-agents").path
            let config: [String: Any] = [
                "mcpServers": [
                    "albumen": [
                        "command": "/absolute/path/to/albumen-mcp",
                        "args": ["--library", library],
                        "env": ["ALBUMEN_HOME": home]
                    ]
                ]
            ]
            if let bytes = try? JSONSerialization.data(withJSONObject: config, options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]) {
                snippet = String(decoding: bytes, as: UTF8.self)
            }
        }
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
        if sandboxed {
            AgentConfig.shared.status = "External agents need a separate standalone albumen-mcp. The helper inside this app works only with Albumen. Download albumen-macos-arm64 from https://github.com/jay-the-maker/albumen/releases, replace /absolute/path/to/albumen-mcp below with its location, and allow your agent to read the photo folder."
            return
        }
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
    private(set) var current = ""
    private(set) var failure: String?
    private var process: Process?

    var pid: Int32? {
        guard let process, process.isRunning else { return nil }
        return process.processIdentifier
    }

    var library: URL? {
        current.isEmpty ? nil : URL(fileURLWithPath: current, isDirectory: true)
    }

    func start(library: URL) {
        // A window that opens after launch calls this again. The server
        // already running for this folder stays the one process.
        if library.path == current && HeldProcesses.lanIsRunning() {
            return
        }
        if current != library.path {
            restartAttempt = 0
            failure = nil
        }
        current = library.path
        generation += 1
        let attempt = generation
        process = nil

        guard let binary = Bundle.main.url(forAuxiliaryExecutable: "albumen-mcp"),
              FileManager.default.isExecutableFile(atPath: binary.path)
        else {
            recordFailure("The library server (albumen-mcp) is missing from this copy of Albumen. Reinstall Albumen.")
            HeldProcesses.stopLan()
            return
        }
        let data: URL
        do {
            data = try AlbumenDataFolder.root()
        } catch {
            recordFailure(error.localizedDescription)
            HeldProcesses.stopLan()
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
        let errors = Pipe()
        let log = ServerErrorLog()
        proc.standardInput = input
        proc.standardOutput = FileHandle.nullDevice
        proc.standardError = errors
        proc.terminationHandler = { ended in
            let code = ended.terminationStatus
            let signal = ended.terminationReason == .uncaughtSignal
            DispatchQueue.global(qos: .utility).async {
                let output = log.finish()
                let reason = PairingState.serverExitReason(output: output, exitCode: code, signal: signal)
                Task { @MainActor in
                    LanHost.shared.lanStopped(library: library, attempt: attempt, reason: reason)
                }
            }
        }
        log.read(from: errors)
        do {
            try proc.run()
        } catch {
            try? errors.fileHandleForWriting.close()
            recordFailure(error.localizedDescription)
            HeldProcesses.stopLan()
            return
        }
        process = proc
        HeldProcesses.trackLan(proc, input: input)
        startedAt = Date()
        ActivityLog.append(level: "info", message: "lan server started")
    }

    private var restartAttempt = 0
    private var stopping = false
    private var startedAt = Date.distantPast
    private var generation = 0

    private func recordFailure(_ reason: String) {
        failure = reason
        ActivityLog.append(level: "error", message: "lan server did not start: \(reason)")
    }

    /// The person asked to try again. A server already running stays running.
    func retry(library: URL) {
        selectionReset()
        if current == library.path, let process, process.isRunning {
            failure = nil
            return
        }
        restartAttempt = 0
        failure = nil
        start(library: library)
    }

    /// A newly chosen device folder grants access to helpers started after
    /// the grant. Restart the library server so it receives that access.
    func restartForFolderAccess() {
        guard let library else { return }
        generation += 1
        process = nil
        HeldProcesses.stopLan()
        restartAttempt = 0
        failure = nil
        start(library: library)
    }

    private func selectionReset() {
        MacFolderAccess.shared.selectionFailure = nil
    }

    /// Called when the current server has published its status.
    func confirmRunning() {
        failure = nil
    }

    /// Quitting stops the library server on purpose, so it is not started again.
    func noteAppStopping() {
        stopping = true
    }

    /// Called when the library server process ends. While this Mac is the
    /// archive, start it again unless the app stopped it on purpose.
    func lanStopped(library: URL, attempt: Int, reason: String) {
        guard !stopping, attempt == generation, current == library.path else { return }
        process = nil
        failure = reason
        ActivityLog.append(level: "error", message: "lan server stopped: \(reason)")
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
            guard !self.stopping, attempt == self.generation, !HeldProcesses.lanIsRunning() else { return }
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

#if os(macOS)
/// Opt-in self-drive for checks on a locked screen. Nothing runs unless
/// ALBUMEN_MAC_DRIVE names a folder under the test's own run folder.
/// It changes the thumbnail size through the same state the slider uses,
/// skims an event through the same handler hover uses, opens a photo and
/// returns, and writes PNGs of the real window's content.

@MainActor
enum MacPairingDrive {
    static func startIfRequested(model: LibraryModel) {
        guard let dir = ProcessInfo.processInfo.environment["ALBUMEN_PAIRING_CAPTURE"], !dir.isEmpty else { return }
        let out = URL(fileURLWithPath: dir, isDirectory: true)
        try? FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
        Task { @MainActor in
            let request = out.appendingPathComponent("request")
            while !Task.isCancelled {
                if let name = try? String(contentsOf: request, encoding: .utf8)
                    .trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty {
                    try? FileManager.default.removeItem(at: request)
                    if name == "settings" {
                        SettingsRequest.shared.open()
                    } else if name.hasPrefix("open-") {
                        // Keep the same settings state as the menu command.
                        SettingsRequest.shared.open()
                    } else {
                        let windows = NSApp.windows.filter {
                            $0.isVisible && $0.contentView != nil && $0.frame.width > 300
                        }
                        for (index, window) in windows.enumerated() {
                            guard let view = window.contentView,
                                  let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds)
                            else { continue }
                            view.cacheDisplay(in: view.bounds, to: rep)
                            if let png = rep.representation(using: .png, properties: [:]) {
                                try? png.write(to: out.appendingPathComponent(name + "-" + String(index) + ".png"))
                            }
                        }
                        let sheetWindows = NSApp.windows.compactMap { $0.attachedSheet }
                        var index = windows.count
                        for window in sheetWindows where !windows.contains(where: { $0 === window }) {
                            if let view = window.contentView,
                               let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) {
                                view.cacheDisplay(in: view.bounds, to: rep)
                                if let png = rep.representation(using: .png, properties: [:]) {
                                    try? png.write(to: out.appendingPathComponent(name + "-" + String(index) + ".png"))
                                }
                            }
                            index += 1
                        }
                        let info: [String: Any] = [
                            "library": model.selectedLibrary?.path ?? "",
                            "served": LanHost.shared.current,
                            "serverPID": Int(LanHost.shared.pid ?? 0),
                            "failure": LanHost.shared.failure ?? "",
                            "selectionFailure": MacFolderAccess.shared.selectionFailure ?? "",
                            "photos": model.photos.count,
                            "windows": windows.map { "\($0.windowNumber):\($0.title)" },
                        ]
                        if let data = try? JSONSerialization.data(withJSONObject: info, options: [.prettyPrinted, .sortedKeys]) {
                            try? data.write(to: out.appendingPathComponent(name + ".json"), options: .atomic)
                        }
                    }
                }
                try? await Task.sleep(nanoseconds: 200_000_000)
            }
        }
    }
}


@MainActor
enum MacBrowseDrive {
    static func startIfRequested(model: LibraryModel) {
        MacPairingDrive.startIfRequested(model: model)
        guard let dir = ProcessInfo.processInfo.environment["ALBUMEN_MAC_DRIVE"], !dir.isEmpty else { return }
        let out = URL(fileURLWithPath: dir, isDirectory: true)
        try? FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
        Task { @MainActor in
            await run(model: model, out: out)
        }
    }

    private static var log: [String] = []

    private static func note(_ line: String) {
        log.append(line)
    }

    private static func pause(_ seconds: Double) async {
        try? await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
    }


    /// A focused drive for slideshow lifecycle, keyboard navigation and summary libraries.
    private static func runSlideshow(model: LibraryModel, out: URL) async {
        for _ in 0..<120 where model.events.isEmpty { await pause(0.5) }
        await pause(3)
        let show = MacSlideshow.shared
        var failures = 0

        func windows() -> [NSWindow] {
            NSApp.windows.filter { $0.isVisible && $0.level == .screenSaver }
        }
        func state(_ label: String) {
            let image = show.currentImage.map { "\($0.width)x\($0.height)" } ?? "none"
            note("\(label): presented=\(show.isPresented) active=\(show.isActive) origin=\(show.origin) count=\(show.playback.count) position=\(show.playback.position) id=\(show.playback.currentID ?? "none") image=\(image) cached=\(show.cachedImageIDs.count) windows=\(windows().count) monitors=\(show.presentation.monitorCount) timer=\(show.hasPendingTimer) note=\(show.note ?? "none")")
        }
        func check(_ condition: Bool, _ label: String) {
            state(label)
            note((condition ? "DRIVE PASS " : "DRIVE FAIL ") + label)
            if !condition { failures += 1 }
        }
        func key(_ code: UInt16) async {
            let chars: String
            switch code {
            case 53: chars = "\u{1b}"
            case 124: chars = String(UnicodeScalar(NSRightArrowFunctionKey)!)
            case 123: chars = String(UnicodeScalar(NSLeftArrowFunctionKey)!)
            default: chars = " "
            }
            let window = windows().first ?? NSApp.keyWindow ?? NSApp.windows.first { $0.isVisible }
            if let event = NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window?.windowNumber ?? 0, context: nil,
                characters: chars, charactersIgnoringModifiers: chars,
                isARepeat: false, keyCode: code
            ) {
                NSApp.postEvent(event, atStart: false)
            }
            await pause(0.15)
        }
        func closed() -> Bool {
            !show.isPresented && !show.isActive && windows().isEmpty
                && !show.presentation.isOpen && show.cachedImageIDs.isEmpty && !show.hasPendingTimer
        }

        guard let event = model.events.max(by: { $0.photos.count < $1.photos.count }) else {
            check(false, "synthetic library loaded")
            finishDrive(out: out)
            return
        }
        model.openDay = nil
        await pause(0.5)
        model.openDay = event.id
        await pause(2.5)
        NSApp.activate(ignoringOtherApps: true)
        show.setInterval(4)
        show.setInterval(3)

        SlideshowRequest.shared.request()
        await pause(1)
        check(show.isPresented && show.isActive && show.origin == .event
              && show.playback.count == event.photos.count && show.currentImage != nil
              && windows().count == 1 && show.presentation.monitorCount == 2, "start from open event")
        capture("01-start", out: out)
        await pause(2.2)
        check(!show.controlsVisible, "controls hide while idle")
        await key(53)
        await pause(0.8)
        check(closed(), "Esc exits full screen")
        capture("02-exited", out: out)

        // Manual next shortly before the automatic advance gives the chosen photo a full interval.
        show.setInterval(3)
        show.start(photos: event.photos, origin: .event)
        await pause(2.3)
        let ids = event.photos.map(\.id).filter { id in
            guard let root = try? AlbumenDataFolder.root() else { return false }
            return PreviewStore.standard()?.hasPreview(key: id) == true
                || FileManager.default.fileExists(atPath: ThumbDiskCache.file(dataRoot: root, id: id).path)
        }
        let before = show.playback.currentID
        await key(124)
        let manual = show.playback.currentID
        let chosenAt = Date()
        state("manual next")
        await pause(1.8)
        check(manual != before && show.playback.currentID == manual
              && show.playback.ids.indices.contains(show.playback.index)
              && ids.contains(manual ?? ""), "manual next stays past the old timer")
        capture("03-manual-next", out: out)

        await pause(max(0, 3.7 - Date().timeIntervalSince(chosenAt)))
        check(show.playback.currentID != manual && show.playback.position == 3, "automatic advance follows the new interval")

        show.start(photos: Array(event.photos.dropFirst(2)), origin: .event)
        await pause(0.5)
        await key(124)
        await pause(2.2)
        let beforePrevious = show.playback.currentID
        await key(123)
        let previous = show.playback.currentID
        let previousPosition = show.playback.position
        await pause(1.6)
        check(previous != beforePrevious && previousPosition == 1 && show.playback.currentID == previous, "manual previous stays past the old timer")

        // Restart near the end of an interval.
        show.start(photos: event.photos, origin: .event)
        await pause(2.4)
        show.start(photos: event.photos, origin: .event)
        await pause(1.6)
        check(show.isActive && show.playback.position == 1 && windows().count == 1
              && show.presentation.monitorCount == 2, "restart waits a full interval")

        // An empty restart closes everything.
        show.start(photos: [], origin: .view)
        await pause(0.3)
        check(closed() && show.note == "Nothing to play here yet.", "empty restart closes slideshow")

        // Synthetic items whose previews were never saved.
        let missing = (1...3).map {
            LibraryPhoto(id: "drive-no-preview-\($0).jpg", name: "drive-no-preview-\($0).jpg",
                         date: nil, day: "2024-01-01", fileURL: nil, assetLocalID: nil)
        }
        show.start(photos: missing, origin: .view)
        await pause(1)
        check(closed() && show.note == "No saved previews to play yet.", "items without saved previews close cleanly")
        capture("04-no-previews", out: out)

        // Walk through the event and confirm the decoded cache stays small.
        show.start(photos: event.photos, origin: .event)
        await pause(0.7)
        show.togglePause()
        var maxCached = show.cachedImageIDs.count
        for _ in 0..<event.photos.count {
            await key(124)
            await pause(0.2)
            maxCached = max(maxCached, show.cachedImageIDs.count)
        }
        note("maximum cached images=\(maxCached)")
        check(maxCached <= 3 && show.isActive, "cache stays bounded while browsing the event")
        await key(53)
        await pause(0.5)
        check(closed(), "Esc exits paused slideshow")

        // The library on screen becomes a summary; the saved index still has every photo.
        let summary = SavedEventsSummary.make(
            libraryName: model.sourceLabel,
            catalog: LibraryCatalogBuilder.snapshot(of: model.photos)
        )
        model.showSummaryForSlideshowDrive(summary, open: event.id)
        await pause(0.5)
        check(model.detail == .summary && model.photos(on: event.id).isEmpty, "library is a summary")
        SlideshowRequest.shared.request()
        await pause(0.05)
        capture("05-summary-loading", out: out)
        await pause(1.5)
        check(show.isActive && show.origin == .event && show.playback.count == event.photos.count
              && show.currentImage != nil, "open event in summary plays all indexed photos")
        capture("06-summary-event", out: out)
        await key(53)
        await pause(0.6)

        model.openDay = nil
        await pause(0.5)
        SlideshowRequest.shared.request()
        await pause(1.5)
        let expected = summary.rows.reduce(0) { $0 + $1.count }
        check(show.isActive && show.playback.count == expected && expected > summary.rows.count,
              "summary events play all indexed photos")
        capture("07-summary-all", out: out)
        await key(53)
        await pause(0.6)
        check(closed(), "summary slideshow exits")

        // Clear saved images only in this opt-in, isolated test run, then play
        // the whole library through the same request as Play Slideshow.
        let env = ProcessInfo.processInfo.environment
        if env["ALBUMEN_MAC_DRIVE_CLEAR_TEST_PREVIEWS"] == "1",
           let home = env["ALBUMEN_HOME"], !home.isEmpty,
           let root = try? AlbumenDataFolder.root(),
           URL(fileURLWithPath: home).resolvingSymlinksInPath().path == root.resolvingSymlinksInPath().path,
           let library = model.selectedLibrary,
           !AlbumenDataFolder.isInside(library: library, data: root) {
            let thumbs = root.appendingPathComponent("browser", isDirectory: true).appendingPathComponent("thumbs", isDirectory: true)
            func clearSavedTestImages() {
                PreviewStore.standard()?.reset()
                try? FileManager.default.removeItem(at: thumbs)
            }
            model.openDay = nil
            await pause(0.2)
            clearSavedTestImages()
            let savedNow = (PreviewStore.standard()?.usage().photos ?? 0)
                + ((try? FileManager.default.contentsOfDirectory(atPath: thumbs.path))?.count ?? 0)
            note("saved images before no-preview library drive=\(savedNow)")
            SlideshowRequest.shared.request()
            await pause(2)
            check(savedNow == 0 && closed() && show.playback.count == expected
                  && show.note == "No saved previews to play yet.", "whole library without previews closes cleanly")
            capture("08-library-no-previews", out: out)
        }

        if let root = try? AlbumenDataFolder.root() {
            let saved = (try? String(contentsOf: SlideshowTiming.file(in: root), encoding: .utf8)) ?? ""
            check(saved == "3.0\n", "interval saved with a decimal point")
        }
        note("DRIVE RESULT failures=\(failures)")
        finishDrive(out: out)
    }

    private static func finishDrive(out: URL) {
        let text = log.joined(separator: "\n") + "\n"
        try? text.write(to: out.appendingPathComponent("drive.log"), atomically: true, encoding: .utf8)
        try? "done\n".write(to: out.appendingPathComponent("done"), atomically: true, encoding: .utf8)
    }

    private static func run(model: LibraryModel, out: URL) async {
        if ProcessInfo.processInfo.environment["ALBUMEN_MAC_DRIVE_SLIDESHOW"] == "1" {
            await runSlideshow(model: model, out: out)
            return
        }
        // Wait for the saved catalog to fill the grid.
        for _ in 0..<120 where model.events.isEmpty {
            await pause(0.5)
        }
        await pause(3)
        MacThumbnailSize.shared.loadIfNeeded()
        note("start size=\(MacThumbnailSize.shared.size) events=\(model.events.count) photos=\(model.photos.count)")
        MacThumbnailSize.shared.set(ThumbnailSize.standard)
        await pause(2)
        capture("01-events-standard", out: out)

        MacThumbnailSize.shared.larger()
        MacThumbnailSize.shared.larger()
        MacThumbnailSize.shared.larger()
        await pause(2)
        note("larger size=\(MacThumbnailSize.shared.size)")
        capture("02-events-large", out: out)

        MacThumbnailSize.shared.set(ThumbnailSize.minimum)
        await pause(2)
        note("small size=\(MacThumbnailSize.shared.size)")
        capture("03-events-small", out: out)

        MacThumbnailSize.shared.set(ThumbnailSize.standard)
        await pause(1.5)

        // Open the largest event once and go back, so its thumbnails are saved before skimming.
        if let event = model.events.max(by: { $0.photos.count < $1.photos.count }) {
            model.openDay = event.id
            await pause(2.5)
            capture("03b-event-opened", out: out)
            model.openDay = nil
            await pause(2)
        }

        // Skim the event with the most photos, at three pointer positions.
        if let event = model.events.max(by: { $0.photos.count < $1.photos.count }) {
            let ids = event.photos.map(\.id)
            note("skim event=\(event.id) photos=\(ids.count) frames=\(EventSkimPlan.frames(ids).count)")
            for (i, f) in [0.1, 0.5, 0.9].enumerated() {
                EventSkim.shared.skim(eventID: event.id, photoIDs: ids, fraction: f)
                await pause(1.2)
                note("skim fraction=\(f) shown=\(EventSkim.shared.shownID ?? "none") saved=\(EventSkim.shared.images.count)")
                capture("04-skim-\(i + 1)", out: out)
            }
            EventSkim.shared.end(eventID: event.id)
            await pause(1)
            note("skim ended event=\(EventSkim.shared.eventID ?? "none")")
            capture("05-skim-left", out: out)
            model.openDay = event.id
            await pause(2.5)
            MacThumbnailSize.shared.larger()
            MacThumbnailSize.shared.larger()
            await pause(1.5)
            note("photos size=\(MacThumbnailSize.shared.size)")
            capture("06-photos-large", out: out)
            MacThumbnailSize.shared.smaller()
            MacThumbnailSize.shared.smaller()
            MacThumbnailSize.shared.smaller()
            MacThumbnailSize.shared.smaller()
            await pause(1.5)
            note("photos size=\(MacThumbnailSize.shared.size)")
            capture("07-photos-small", out: out)

            if let photo = event.photos.first {
                model.viewer = photo
                await pause(2.5)
                capture("08-viewer", out: out)
                model.viewer = nil
                await pause(1.5)
                capture("09-returned", out: out)
            }
            model.openDay = nil

        }
        // Open the largest event so its photos have saved thumbnails, then play that event.
        if let event = model.events.max(by: { $0.photos.count < $1.photos.count }) {
            model.openDay = event.id
            await pause(2.5)
        }
        // Slideshow: the open event, keys through the same handler the keyboard uses.
        let show = MacSlideshow.shared
        SlideshowRequest.shared.request()
        await pause(2.5)
        note("slideshow active=\(show.isActive) origin=\(show.origin) count=\(show.playback.count) at=\(show.playback.currentID ?? "none") playing=\(show.playback.playing) image=\(show.currentImage != nil) slideshowWindow=\(NSApp.windows.filter { $0.isVisible && $0.level == .screenSaver }.map { "\($0.frame.width)x\($0.frame.height)" }) windows=\(NSApp.windows.filter { $0.contentView != nil }.map { "\($0.frame.width)x\($0.frame.height) fsPrimary=\($0.collectionBehavior.contains(.fullScreenPrimary)) fsNone=\($0.collectionBehavior.contains(.fullScreenNone)) visible=\($0.isVisible)" }) screen=\(NSScreen.main?.frame.size ?? .zero)")
        capture("10-slideshow-start", out: out)
        show.handle(.togglePause)
        await pause(0.6)
        let pausedAt = show.playback.currentID
        await pause(show.interval + 1)
        note("slideshow paused playing=\(show.playback.playing) stayed=\(show.playback.currentID == pausedAt)")
        show.handle(.next)
        await pause(1.5)
        note("slideshow next at=\(show.playback.position) id=\(show.playback.currentID ?? "none")")
        capture("11-slideshow-next", out: out)
        show.handle(.previous)
        await pause(1.2)
        note("slideshow previous at=\(show.playback.position) id=\(show.playback.currentID ?? "none")")
        show.handle(.togglePause)
        await pause(show.interval + 1.2)
        note("slideshow playing=\(show.playback.playing) advanced to=\(show.playback.position)")
        await pause(3)
        note("slideshow controls hidden=\(!show.controlsVisible)")
        capture("12-slideshow-controls-hidden", out: out)
        show.handle(.exit)
        await pause(2)
        note("slideshow exited active=\(show.isActive) slideshowWindow=\(NSApp.windows.filter { $0.isVisible && $0.level == .screenSaver }.map { "\($0.frame.width)x\($0.frame.height)" })")
        capture("13-slideshow-exited", out: out)

        MacThumbnailSize.shared.set(240)
        await pause(1)
        note("saved size=\(MacThumbnailSize.shared.size)")
        let text = log.joined(separator: "\n") + "\n"
        try? text.write(to: out.appendingPathComponent("drive.log"), atomically: true, encoding: .utf8)
        try? "done\n".write(to: out.appendingPathComponent("done"), atomically: true, encoding: .utf8)
    }

    private static func capture(_ name: String, out: URL) {
        let slide = NSApp.windows.filter { $0.isVisible && $0.level == .screenSaver && $0.contentView != nil }
        let windows = slide.isEmpty ? NSApp.windows.filter { $0.contentView != nil && $0.frame.width > 400 && !($0 is NSPanel) } : slide
        guard let window = windows.first(where: { $0.isVisible }) ?? windows.first,
              let view = window.contentView,
              let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds)
        else {
            note("capture \(name) failed: no window")
            return
        }
        view.cacheDisplay(in: view.bounds, to: rep)
        guard let png = rep.representation(using: .png, properties: [:]) else {
            note("capture \(name) failed: no png")
            return
        }
        try? png.write(to: out.appendingPathComponent(name + ".png"))
        note("capture \(name) \(rep.pixelsWide)x\(rep.pixelsHigh) visible=\(window.isVisible)")
    }
}
#endif
