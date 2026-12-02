// SPDX-License-Identifier: Apache-2.0

import Foundation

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

    /// Saves the folder before any scan. A failure is shown and logged.
    func remember(_ url: URL) -> Bool {
        do {
            try LibraryBookmark.save(url)
            sourceLabel = url.path
            return true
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
        _ = remember(url)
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
        scanProcess?.terminate()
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
        env["ALBUMEN_HOME"] = data.path
        proc.environment = env
        let pipe = Pipe()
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
