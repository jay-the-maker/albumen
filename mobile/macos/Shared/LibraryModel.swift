// SPDX-License-Identifier: Apache-2.0

import Foundation
#if os(macOS)
import Darwin
#endif

@MainActor
final class LibraryModel: ObservableObject {
    enum Section: String, Hashable {
        case events
        case photos
    }

    @Published var photos: [LibraryPhoto] = []
    @Published var status = "Choose a folder of photos. Albumen only reads it."
    @Published var section: Section = .events
    @Published var openDay: String?
    @Published var viewer: LibraryPhoto?
    @Published var sourceLabel = ""
    @Published var busy = false
    let thumbs = ThumbnailStore()

    var events: [LibraryEvent] {
        let groups = Dictionary(grouping: photos, by: \.day)
        return groups.keys.sorted { left, right in
            if left.isEmpty { return false }
            if right.isEmpty { return true }
            return left > right
        }.map { day in
            LibraryEvent(day: day, photos: groups[day] ?? [])
        }
    }

    func photos(on day: String) -> [LibraryPhoto] {
        photos.filter { $0.day == day }
    }

    var viewerList: [LibraryPhoto] {
        if let openDay {
            return photos(on: openDay)
        }
        return photos
    }

    /// Saves the folder before any scan. A refusal writes nothing.
    func remember(_ url: URL) -> Bool {
        do {
            try LibraryBookmark.save(url)
            sourceLabel = url.path
            return true
        } catch AlbumenDataFolder.Failure.insideLibrary {
            status = AlbumenDataFolder.Failure.insideLibrary.localizedDescription
            return false
        } catch {
            status = error.localizedDescription
            sourceLabel = url.path
            #if os(macOS)
            ActivityLog.append(level: "error", message: "could not save the library folder")
            #endif
            return false
        }
    }

    func openFolder(_ url: URL) async {
        if url.path.isEmpty {
            status = "Choose a folder first."
            return
        }
        guard remember(url) else { return }
        sourceLabel = url.path
        #if os(macOS)
        AgentHost.shared.start(library: url)
        await scanStream(url)
        #else
        await scanAll(url)
        #endif
    }

    func restoreFolder() async {
        guard let url = LibraryBookmark.restore() else { return }
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue else {
            status = "The saved folder is not there. Choose it again."
            return
        }
        await openFolder(url)
    }

    private func scanAll(_ url: URL) async {
        busy = true
        status = "Reading photos…"
        let outcome = await Task.detached { () -> Result<[LibraryPhoto], Error> in
            Result { try FolderLibrary.photos(in: url) }
        }.value
        busy = false
        switch outcome {
        case let .failure(error):
            photos = []
            status = error.localizedDescription
        case let .success(items):
            photos = items
            let noun = items.count == 1 ? "photo" : "photos"
            status = items.isEmpty ? "No photos in this folder yet." : "\(items.count) \(noun). Read only."
            openDay = nil
            viewer = nil
        }
    }

    #if os(macOS)
    private var scanGeneration = 0
    private var scanProcess: Process?

    func scanStream(_ url: URL) async {
        scanGeneration += 1
        let generation = scanGeneration
        HeldProcesses.stopScan()
        guard let binary = Bundle.main.url(forAuxiliaryExecutable: "albumen-mcp"),
              FileManager.default.isExecutableFile(atPath: binary.path)
        else {
            status = "albumen-mcp is not inside this app. Rebuild with scripts/build-apple.sh."
            ActivityLog.append(level: "error", message: "scan failed, bundled albumen-mcp is missing")
            busy = false
            return
        }
        guard let data = try? AlbumenDataFolder.root() else {
            status = "Albumen could not open its data folder."
            return
        }
        busy = true
        photos = []
        openDay = nil
        viewer = nil
        status = "Reading photos…"
        let proc = Process()
        proc.executableURL = binary
        proc.arguments = ["--library", url.path, "--scan-stream"]
        var env = ProcessInfo.processInfo.environment
        // The same folder the app resolved, including an `ALBUMEN_HOME` override.
        env["ALBUMEN_HOME"] = data.path
        proc.environment = env
        let pipe = Pipe()
        let input = Pipe()
        proc.standardInput = input
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        do {
            try proc.run()
        } catch {
            status = "The library scan did not start. \(error.localizedDescription)"
            ActivityLog.append(level: "error", message: "scan failed to start")
            busy = false
            return
        }
        scanProcess = proc
        HeldProcesses.trackScan(proc, input: input)
        let handle = pipe.fileHandleForReading
        var pending: [LibraryPhoto] = []
        var lastPublish = Date()
        func publish() {
            guard generation == self.scanGeneration else { return }
            if !pending.isEmpty {
                self.photos.append(contentsOf: pending)
                self.photos = FolderLibrary.sortNewestFirst(self.photos)
                pending.removeAll(keepingCapacity: true)
            }
        }
        do {
            for try await line in handle.bytes.lines {
                if generation != scanGeneration { break }
                guard let row = line.data(using: .utf8),
                      let object = try? JSONSerialization.jsonObject(with: row) as? [String: Any],
                      let event = object["event"] as? String
                else { continue }
                if event == "photo" {
                    let path = object["path"] as? String ?? ""
                    let name = object["name"] as? String ?? URL(fileURLWithPath: path).lastPathComponent
                    let day = object["day"] as? String ?? ""
                    pending.append(
                        LibraryPhoto(
                            id: path,
                            name: name,
                            date: Self.dayDate(day),
                            day: day,
                            fileURL: url.appendingPathComponent(path),
                            assetLocalID: nil
                        )
                    )
                    if pending.count >= 40 || Date().timeIntervalSince(lastPublish) > 0.3 {
                        publish()
                        lastPublish = Date()
                    }
                } else if event == "progress" {
                    let dir = object["dir"] as? String ?? ""
                    let seen = object["seen"] as? Int ?? Int(object["seen"] as? Double ?? 0)
                    let rate = object["per_second"] as? Double ?? 0
                    let whereText = dir.isEmpty ? "the library" : dir
                    status = "Scanning \(whereText) · \(seen) files · \(Int(rate))/s"
                    publish()
                } else if event == "done" {
                    publish()
                    busy = false
                    let noun = photos.count == 1 ? "photo" : "photos"
                    status = photos.isEmpty ? "No photos in this folder yet." : "\(photos.count) \(noun). Read only."
                }
            }
        } catch {
            status = "The library scan stopped. \(error.localizedDescription)"
            ActivityLog.append(level: "error", message: "scan stopped")
        }
        publish()
        busy = false
        if scanProcess === proc {
            scanProcess = nil
        }
        HeldProcesses.stopScanIfCurrent(proc)
    }

    private static func dayDate(_ day: String) -> Date? {
        let parts = day.split(separator: "-")
        guard parts.count == 3,
              let year = Int(parts[0]),
              let month = Int(parts[1]),
              let day = Int(parts[2])
        else { return nil }
        var components = DateComponents()
        components.calendar = Calendar(identifier: .gregorian)
        components.timeZone = TimeZone(identifier: "UTC")
        components.year = year
        components.month = month
        components.day = day
        return components.date
    }
    #endif

    func show(assets: [LibraryPhoto], label: String) {
        photos = FolderLibrary.sortNewestFirst(assets)
        sourceLabel = label
        let noun = photos.count == 1 ? "photo" : "photos"
        status = photos.isEmpty ? "No photos to show." : "\(photos.count) \(noun). Read only."
        openDay = nil
        viewer = nil
    }
}

#if os(macOS)
struct HeldProcess {
    let process: Process
    let input: Pipe
}

enum ProcessStop {
    /// Close the child's stdin, ask it to exit, and wait. A child that is
    /// still running after a short wait is stopped so the scan lock is released.
    static func stop(_ held: HeldProcess) {
        try? held.input.fileHandleForWriting.close()
        let proc = held.process
        if proc.isRunning {
            proc.terminate()
            let deadline = Date().addingTimeInterval(2)
            while proc.isRunning, Date() < deadline {
                Thread.sleep(forTimeInterval: 0.05)
            }
            if proc.isRunning {
                kill(proc.processIdentifier, SIGKILL)
            }
        }
        if proc.processIdentifier > 0 {
            proc.waitUntilExit()
        }
    }
}

/// The MCP server and the scan child. Quit and the last window close stop both.
enum HeldProcesses {
    private static let gate = NSLock()
    private static var server: HeldProcess?
    private static var serverPidFile: String?
    private static var attachedPid: Int32 = 0
    private static var scan: HeldProcess?

    static func trackServer(_ process: Process, input: Pipe, pidFile: String) {
        let previous = swapServer(HeldProcess(process: process, input: input), pidFile: pidFile)
        if let previous {
            ProcessStop.stop(previous)
        }
    }

    static func noteAttachedServer(pid: Int32, pidFile: String) {
        gate.lock()
        attachedPid = pid
        serverPidFile = pidFile
        gate.unlock()
    }

    static func trackScan(_ process: Process, input: Pipe) {
        let previous = swapScan(HeldProcess(process: process, input: input))
        if let previous {
            ProcessStop.stop(previous)
        }
    }

    static func stopScan() {
        if let held = swapScan(nil) {
            ProcessStop.stop(held)
        }
    }

    static func stopScanIfCurrent(_ process: Process) {
        gate.lock()
        let held: HeldProcess?
        if scan?.process === process {
            held = scan
            scan = nil
        } else {
            held = nil
        }
        gate.unlock()
        if let held {
            ProcessStop.stop(held)
        }
    }

    static func stopAll() {
        gate.lock()
        let heldServer = server
        server = nil
        let pidFile = serverPidFile
        serverPidFile = nil
        let pid = attachedPid
        attachedPid = 0
        let heldScan = scan
        scan = nil
        gate.unlock()
        if let heldServer {
            ProcessStop.stop(heldServer)
        }
        stopPid(pid)
        if let pidFile {
            try? FileManager.default.removeItem(atPath: pidFile)
        }
        if let heldScan {
            ProcessStop.stop(heldScan)
        }
    }

    private static func swapServer(_ next: HeldProcess?, pidFile: String?) -> HeldProcess? {
        gate.lock()
        let previous = server
        server = next
        if let pidFile {
            serverPidFile = pidFile
        } else if next == nil {
            serverPidFile = nil
        }
        if next != nil {
            attachedPid = 0
        }
        gate.unlock()
        return previous
    }

    private static func swapScan(_ next: HeldProcess?) -> HeldProcess? {
        gate.lock()
        let previous = scan
        scan = next
        gate.unlock()
        return previous
    }

    private static func stopPid(_ pid: Int32) {
        guard pid > 1, pid != getpid() else { return }
        guard kill(pid, 0) == 0 else { return }
        kill(pid, SIGTERM)
        let deadline = Date().addingTimeInterval(2)
        while kill(pid, 0) == 0, Date() < deadline {
            Thread.sleep(forTimeInterval: 0.05)
        }
        if kill(pid, 0) == 0 {
            kill(pid, SIGKILL)
        }
    }
}
#endif
