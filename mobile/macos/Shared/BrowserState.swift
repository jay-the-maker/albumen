// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import Foundation

/// How a library folder is opened. A saved catalog fills the grid. A scan
/// runs when that folder has no finished catalog yet, and when the person
/// asks to rescan.
enum LibraryLaunch: Equatable {
    case loadCache
    case scan

    var walksLibrary: Bool {
        switch self {
        case .loadCache:
            return false
        case .scan:
            return true
        }
    }
}

enum LibraryLaunchPlan {
    static func choose(hasCatalog: Bool) -> LibraryLaunch {
        hasCatalog ? .loadCache : .scan
    }

    static func rescan() -> LibraryLaunch {
        .scan
    }
}

/// Arguments for the bundled `albumen-mcp`. The catalog command reads the
/// data folder. The scan command walks the library.
enum McpArguments {
    static func catalog(library: String) -> [String] {
        ["--library", library, "--catalog"]
    }

    static func scan(library: String) -> [String] {
        ["--library", library, "--scan-stream"]
    }

    /// The local library server. It reads the saved catalog and does not scan.
    static func serveLan(library: String) -> [String] {
        ["--library", library, "--serve-lan"]
    }
}

/// The folder currently on screen. Switching folders drops the previous list
/// so two libraries are not shown together.
struct LibrarySession: Equatable {
    private(set) var libraryPath: String
    private(set) var photoIDs: [String]
    private(set) var loadedFromCache: Bool

    init(libraryPath: String) {
        self.libraryPath = libraryPath
        photoIDs = []
        loadedFromCache = false
    }

    mutating func showCached(_ ids: [String]) {
        photoIDs = ids
        loadedFromCache = true
    }

    mutating func showScanned(_ ids: [String]) {
        photoIDs = ids
        loadedFromCache = false
    }

    mutating func switchLibrary(to path: String) {
        guard path != libraryPath else { return }
        libraryPath = path
        photoIDs = []
        loadedFromCache = false
    }
}

/// One sidebar destination. Highlighting follows this value alone.
enum SidebarItem: String, Equatable, CaseIterable {
    case events
    case photos
    case places
    case people
    case favorites
    case flagged
    case albums
    case pair
    case agents
    case diagnostics

    /// The library views that stay in the sidebar.
    static let librarySection: [SidebarItem] = [.events, .photos, .places, .people, .favorites, .flagged]

    /// Agent and diagnostic tools, kept in Settings.
    static let advancedSection: [SidebarItem] = [.agents, .diagnostics]
}

/// The three pages inside Settings.
enum SettingsTab: String, CaseIterable, Equatable {
    case devices
    case library
    case advanced

    static let order: [SettingsTab] = [.devices, .library, .advanced]

    var title: String {
        switch self {
        case .devices:
            return "Devices"
        case .library:
            return "Library"
        case .advanced:
            return "Advanced"
        }
    }
}

enum PhotoCountText {
    static func line(_ count: Int, mixed: Bool = false) -> String {
        let noun: String
        if mixed {
            noun = count == 1 ? "item" : "items"
        } else {
            noun = count == 1 ? "photo" : "photos"
        }
        return "\(grouped(count)) \(noun)"
    }

    static func grouped(_ count: Int) -> String {
        let digits = String(max(count, 0))
        var out = ""
        for (offset, character) in digits.reversed().enumerated() {
            if offset > 0 && offset.isMultiple(of: 3) {
                out.append(",")
            }
            out.append(character)
        }
        return String(out.reversed())
    }
}

/// The Mac Settings command asks the library window to open Settings.
final class SettingsRequest {
    static let shared = SettingsRequest()
    var open: () -> Void = {}
}

struct SidebarSelection: Equatable {
    var item: SidebarItem

    init(item: SidebarItem = .events) {
        self.item = item
    }

    mutating func select(_ item: SidebarItem) {
        self.item = item
    }

    func isHighlighted(_ candidate: SidebarItem) -> Bool {
        item == candidate
    }
}

/// A diagnostics line from the data folder, shown as text rather than raw JSON.
struct DiagnosticEntry: Equatable, Identifiable {
    var id: Int
    var at: String
    var level: String
    var job: String
    var message: String
}

enum DiagnosticsText {
    /// How many lines the Diagnostics page shows. The newest lines are kept.
    static let screenLimit = 100

    static func entries(jsonl: String) -> [DiagnosticEntry] {
        var parsed: [DiagnosticEntry] = []
        for line in jsonl.split(whereSeparator: \.isNewline) {
            guard let object = jsonObject(String(line)) else { continue }
            let level = stringField(object, "level")
            guard level == "info" || level == "warning" || level == "error" else { continue }
            parsed.append(
                DiagnosticEntry(
                    id: parsed.count,
                    at: stringField(object, "at"),
                    level: level,
                    job: stringField(object, "job"),
                    message: stringField(object, "message")
                )
            )
        }
        let newestFirst = parsed.reversed().enumerated().map { offset, entry in
            DiagnosticEntry(
                id: offset,
                at: entry.at,
                level: entry.level,
                job: entry.job,
                message: entry.message
            )
        }
        return newestFirst
    }

    static func screenEntries(jsonl: String) -> [DiagnosticEntry] {
        Array(entries(jsonl: jsonl).prefix(screenLimit))
    }

    static func summary(statusJSON: String) -> String {
        guard let object = jsonObject(statusJSON), !object.isEmpty else {
            return "No job yet."
        }
        let job = stringField(object, "job")
        let state = stringField(object, "state")
        let jobLabel = job.isEmpty ? "idle" : job
        let stateLabel = state.isEmpty ? "idle" : state
        return """
        Job: \(jobLabel) (\(stateLabel))
        Files scanned: \(numberField(object, "files_scanned"))
        Files read: \(numberField(object, "files_read"))
        Files per second: \(rateField(object))
        """
    }

    static func page(statusJSON: String, activityJSONL: String) -> String {
        var lines = [summary(statusJSON: statusJSON), "", "Recent activity, newest first"]
        let rows = screenEntries(jsonl: activityJSONL)
        if rows.isEmpty {
            lines.append("No activity yet.")
        } else {
            if entries(jsonl: activityJSONL).count > rows.count {
                lines.append("Showing the \(rows.count) newest entries.")
            }
            for entry in rows {
                lines.append("\(entry.at)  \(entry.level)  \(entry.job)  \(entry.message)")
            }
        }
        return lines.joined(separator: "\n")
    }

    /// The saved report. Paths under `dataPath` become `<data>` when that
    /// string is non-empty.
    static func reportJSON(statusJSON: String, activityJSONL: String, dataPath: String) -> String {
        let rows: [[String: String]] = entries(jsonl: activityJSONL).map { entry in
            [
                "at": redact(entry.at, dataPath: dataPath),
                "level": entry.level,
                "job": entry.job,
                "message": redact(entry.message, dataPath: dataPath),
            ]
        }
        let payload: [String: Any] = [
            "summary": redact(summary(statusJSON: statusJSON), dataPath: dataPath),
            "entries": rows,
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: payload, options: [.prettyPrinted, .sortedKeys]),
              var text = String(data: data, encoding: .utf8)
        else { return "{}\n" }
        if !text.hasSuffix("\n") {
            text += "\n"
        }
        return text
    }

    private static func redact(_ text: String, dataPath: String) -> String {
        guard !dataPath.isEmpty else { return text }
        return text.replacingOccurrences(of: dataPath, with: "<data>")
    }

    private static func jsonObject(_ text: String) -> [String: Any]? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, let data = trimmed.data(using: .utf8) else { return nil }
        return try? JSONSerialization.jsonObject(with: data) as? [String: Any]
    }

    private static func stringField(_ object: [String: Any], _ key: String) -> String {
        if let text = object[key] as? String { return text }
        if let number = object[key] as? NSNumber { return number.stringValue }
        return ""
    }

    private static func numberField(_ object: [String: Any], _ key: String) -> String {
        if let number = object[key] as? NSNumber { return number.stringValue }
        if let number = object[key] as? Int { return String(number) }
        return "0"
    }

    private static func rateField(_ object: [String: Any]) -> String {
        let number: Double
        if let value = object["files_per_second"] as? Double {
            number = value
        } else if let value = object["files_per_second"] as? Int {
            number = Double(value)
        } else if let value = object["files_per_second"] as? NSNumber {
            number = value.doubleValue
        } else {
            number = 0
        }
        return String(format: "%.1f", number)
    }
}

/// How far the photo viewer is zoomed, and what that allows. Scale 1 is the
/// whole photo fitted to the screen.
struct ViewerZoom: Equatable {
    static let fitScale: CGFloat = 1
    static let zoomedThreshold: CGFloat = 1.01
    static let readableFloor: CGFloat = 2.5

    var scale: CGFloat = ViewerZoom.fitScale

    var isZoomed: Bool { scale > ViewerZoom.zoomedThreshold }

    /// Next and previous photo only while the whole photo is in view. A drag
    /// while zoomed pans the photo.
    var allowsPaging: Bool { !isZoomed }

    /// The photo scaled to fit inside the view, never enlarged past the view.
    static func fitSize(image: CGSize, in view: CGSize) -> CGSize {
        guard image.width > 0, image.height > 0, view.width > 0, view.height > 0 else { return .zero }
        let ratio = min(view.width / image.width, view.height / image.height)
        return CGSize(width: image.width * ratio, height: image.height * ratio)
    }

    /// Far enough that one photo pixel is two screen pixels, so detail is
    /// readable, and never below four times the fitted size.
    static func maxScale(imagePixels: CGSize, fitSize: CGSize, screenScale: CGFloat) -> CGFloat {
        guard fitSize.width > 0, screenScale > 0 else { return 4 }
        let pixelsPerFittedPoint = imagePixels.width / fitSize.width
        let native = pixelsPerFittedPoint / screenScale * 2
        return min(max(native, 4), 40)
    }

    /// Double tap zooms in to fill the view with the photo's short side, or at
    /// least 2.5 times, and a second double tap returns to the fitted photo.
    static func doubleTapScale(current: CGFloat, fitSize: CGSize, viewSize: CGSize, maxScale: CGFloat) -> CGFloat {
        if current > zoomedThreshold { return fitScale }
        guard fitSize.width > 0, fitSize.height > 0 else { return readableFloor }
        let fill = max(viewSize.width / fitSize.width, viewSize.height / fitSize.height)
        return min(max(readableFloor, fill), maxScale)
    }
}


/// Sizes for the iPhone browsing screens. The views lay themselves out with these exact numbers,
/// so a test can prove that tiles never overlap and rows never run past the screen.
enum PhoneGridLayout {
    /// The width of a current iPhone, used until the real width is measured.
    static let referenceWidth: CGFloat = 393

    struct Metrics: Equatable {
        var columns: Int
        var tile: CGFloat
        var spacing: CGFloat
        var rowSpacing: CGFloat
        var inset: CGFloat
        /// Space under each tile for a title and a count. Zero when tiles have no caption.
        var captionGap: CGFloat
        var captionHeight: CGFloat

        var rowHeight: CGFloat { tile + captionGap + captionHeight }
    }

    /// Photos mode: an even square grid, no captions.
    static func photos(width: CGFloat) -> Metrics {
        let columns = width >= 700 ? 5 : (width >= 500 ? 4 : 3)
        return make(width: width, columns: columns, spacing: 2, rowSpacing: 2, inset: 0, captionGap: 0, captionHeight: 0)
    }

    /// Events mode: two cards across, each with a title and a count underneath.
    static func events(width: CGFloat) -> Metrics {
        let columns = width >= 700 ? 4 : (width >= 500 ? 3 : 2)
        return make(width: width, columns: columns, spacing: 12, rowSpacing: 16, inset: 16, captionGap: 6, captionHeight: 38)
    }

    private static func make(width: CGFloat, columns: Int, spacing: CGFloat, rowSpacing: CGFloat, inset: CGFloat, captionGap: CGFloat, captionHeight: CGFloat) -> Metrics {
        let usable = max(0, width - inset * 2 - spacing * CGFloat(columns - 1))
        let tile = (usable / CGFloat(columns)).rounded(.down)
        return Metrics(columns: columns, tile: tile, spacing: spacing, rowSpacing: rowSpacing, inset: inset, captionGap: captionGap, captionHeight: captionHeight)
    }

    /// Where each tile (image and caption) sits, row by row, for a screen of this width.
    static func frames(count: Int, metrics: Metrics) -> [CGRect] {
        guard count > 0, metrics.columns > 0 else { return [] }
        return (0..<count).map { index in
            let row = index / metrics.columns
            let column = index % metrics.columns
            return CGRect(
                x: metrics.inset + CGFloat(column) * (metrics.tile + metrics.spacing),
                y: CGFloat(row) * (metrics.rowHeight + metrics.rowSpacing),
                width: metrics.tile,
                height: metrics.rowHeight
            )
        }
    }
}

/// The one quiet line under the title.
enum PhoneStatusText {
    static func line(
        connection: String,
        access: PhoneAccess,
        indexPercent: Int?,
        counts: BackupCounts,
        photoCount: Int
    ) -> String? {
        if !connection.isEmpty { return connection }
        if access == .denied {
            return "Allow Photos access in Settings to see which photos on this iPhone are backed up."
        }
        if let indexPercent { return "Checking your library · \(indexPercent)%" }
        if access == .allowed, counts.phoneTotal > 0 { return counts.summaryLine }
        if photoCount > 0 { return "\(PhotoCountText.grouped(photoCount)) photos" }
        return nil
    }
}


/// The thumbnail size the Mac grid draws, set by the bottom bar's slider or
/// by Cmd+= and Cmd+-. It is remembered in Albumen's data folder.
enum ThumbnailSize {
    static let minimum: Double = 90
    static let maximum: Double = 360
    static let standard: Double = 170
    static let step: Double = 30
    static let fileName = "thumbnail-size.txt"

    static func clamp(_ value: Double) -> Double {
        guard value.isFinite else { return standard }
        return min(maximum, max(minimum, value))
    }

    static func larger(_ value: Double) -> Double { clamp(clamp(value) + step) }
    static func smaller(_ value: Double) -> Double { clamp(clamp(value) - step) }

    static func file(in dataRoot: URL) -> URL {
        dataRoot.appendingPathComponent("browser", isDirectory: true).appendingPathComponent(fileName)
    }

    /// The saved size, or the standard size when nothing valid is saved.
    static func load(dataRoot: URL) -> Double {
        guard let text = try? String(contentsOf: file(in: dataRoot), encoding: .utf8),
              let value = Double(text.trimmingCharacters(in: .whitespacesAndNewlines)),
              value.isFinite
        else { return standard }
        return clamp(value)
    }

    /// Writes the size under the data folder. Nothing is written when the data
    /// folder is the photo library or sits inside it.
    @discardableResult
    static func save(_ value: Double, dataRoot: URL, libraryPath: String?) -> Bool {
        if let libraryPath, !libraryPath.isEmpty,
           AlbumenDataFolder.isInside(library: URL(fileURLWithPath: libraryPath, isDirectory: true), data: dataRoot) {
            return false
        }
        let url = file(in: dataRoot)
        do {
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try String(format: "%.1f\n", clamp(value)).write(to: url, atomically: true, encoding: .utf8)
            return true
        } catch {
            return false
        }
    }
}

/// Which photos an event tile skims through, and which one a pointer
/// position shows. At most a fixed number of photos are picked, spread
/// evenly in the event's own order, so a long event costs the same as a short one.
enum EventSkimPlan {
    static let cap = 12

    static func frames(_ ids: [String], cap: Int = cap) -> [String] {
        let limit = max(cap, 1)
        guard ids.count > limit else { return ids }
        guard limit > 1 else { return [ids[0]] }
        return (0..<limit).map { i in
            ids[Int((Double(i) * Double(ids.count - 1) / Double(limit - 1)).rounded())]
        }
    }

    /// The frame under a pointer at the given fraction (0 at the left edge, 1 at the right).
    static func index(fraction: Double, count: Int) -> Int {
        guard count > 0, fraction.isFinite else { return 0 }
        let f = min(0.999999, max(0, fraction))
        return min(count - 1, Int(f * Double(count)))
    }
}


/// Slideshow timing. The interval is remembered in Albumen's data folder.
enum SlideshowTiming {
    static let standard: Double = 3
    static let minimum: Double = 1
    static let maximum: Double = 10
    static let fileName = "slideshow-interval.txt"

    static func clamp(_ value: Double) -> Double {
        guard value.isFinite else { return standard }
        return min(maximum, max(minimum, value))
    }

    static func file(in dataRoot: URL) -> URL {
        dataRoot.appendingPathComponent("browser", isDirectory: true).appendingPathComponent(fileName)
    }

    static func load(dataRoot: URL) -> Double {
        guard let text = try? String(contentsOf: file(in: dataRoot), encoding: .utf8),
              let value = Double(text.trimmingCharacters(in: .whitespacesAndNewlines)),
              value.isFinite
        else { return standard }
        return clamp(value)
    }

    /// Writes the interval under the data folder. Nothing is written when the
    /// data folder is the photo library or sits inside it.
    @discardableResult
    static func save(_ value: Double, dataRoot: URL, libraryPath: String?) -> Bool {
        if let libraryPath, !libraryPath.isEmpty,
           AlbumenDataFolder.isInside(library: URL(fileURLWithPath: libraryPath, isDirectory: true), data: dataRoot) {
            return false
        }
        let url = file(in: dataRoot)
        do {
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try String(format: "%.1f\n", clamp(value)).write(to: url, atomically: true, encoding: .utf8)
            return true
        } catch {
            return false
        }
    }
}

/// Where a slideshow starts from.
enum SlideshowOrigin: Equatable {
    case selection
    case event
    case album
    case view
}

/// Picks the photos a slideshow plays, in the order the library shows them.
enum SlideshowSource {
    /// Selected photos win. On the Events grid, selected events play their
    /// photos in event order. With nothing selected, an open event or album
    /// plays, otherwise the whole current view.
    static func choose(
        view: [LibraryPhoto],
        selectedPhotoIDs: Set<String>,
        eventsView: Bool,
        events: [LibraryEvent],
        selectedEventIDs: Set<String>,
        openEvent: Bool,
        albumOpen: Bool
    ) -> (origin: SlideshowOrigin, photos: [LibraryPhoto]) {
        if !selectedPhotoIDs.isEmpty {
            let picked = view.filter { selectedPhotoIDs.contains($0.id) }
            if !picked.isEmpty { return (.selection, picked) }
        }
        if eventsView && !selectedEventIDs.isEmpty {
            let picked = events.filter { selectedEventIDs.contains($0.id) }.flatMap(\.photos)
            if !picked.isEmpty { return (.selection, picked) }
        }
        if openEvent { return (.event, view) }
        if albumOpen { return (.album, view) }
        if eventsView { return (.view, events.flatMap(\.photos)) }
        return (.view, view)
    }

    /// Drops repeats, keeping the first place of each photo.
    static func unique(_ photos: [LibraryPhoto]) -> [LibraryPhoto] {
        var seen = Set<String>()
        return photos.filter { seen.insert($0.id).inserted }
    }
}

/// One running slideshow: which photo is showing, whether it plays, and
/// whether it has ended. Items with no saved image are passed over.
struct SlideshowPlayback: Equatable {
    private(set) var ids: [String] = []
    private(set) var index = 0
    private(set) var playing = false
    private(set) var ended = true
    private(set) var skipped: Set<String> = []

    var currentID: String? {
        guard !ended, ids.indices.contains(index) else { return nil }
        return ids[index]
    }

    var position: Int { ended ? 0 : index + 1 }
    var count: Int { ids.count }

    mutating func start(_ ids: [String]) {
        self.ids = ids
        skipped = []
        index = 0
        ended = ids.isEmpty
        playing = !ids.isEmpty
        if !ended { settleForward() }
    }

    mutating func togglePause() {
        guard !ended else { return }
        playing.toggle()
    }

    mutating func pause() {
        if !ended { playing = false }
    }

    /// Moves to the next photo. Moving by hand keeps the paused or playing state.
    mutating func next() {
        guard !ended else { return }
        index = (index + 1) % ids.count
        settleForward()
    }

    mutating func previous() {
        guard !ended else { return }
        index = (index - 1 + ids.count) % ids.count
        settleBackward()
    }

    /// The timer fired. A paused slideshow stays where it is.
    mutating func tick() {
        guard playing else { return }
        next()
    }

    mutating func exit() {
        ended = true
        playing = false
    }

    /// The photo at the current place has no saved preview or thumbnail.
    /// It is passed over from now on. When nothing is left, the slideshow ends.
    mutating func markCurrentUnavailable() {
        guard let id = currentID else { return }
        skipped.insert(id)
        if skipped.count >= Set(ids).count {
            exit()
            return
        }
        index = (index + 1) % ids.count
        settleForward()
    }

    private mutating func settleForward() {
        var steps = 0
        while let id = currentID, skipped.contains(id), steps < ids.count {
            index = (index + 1) % ids.count
            steps += 1
        }
    }

    private mutating func settleBackward() {
        var steps = 0
        while let id = currentID, skipped.contains(id), steps < ids.count {
            index = (index - 1 + ids.count) % ids.count
            steps += 1
        }
    }
}

/// Keys a slideshow answers to.
enum SlideshowKey: Equatable {
    case togglePause
    case next
    case previous
    case exit

    /// macOS virtual key codes: space 49, left 123, right 124, escape 53.
    static func from(keyCode: UInt16) -> SlideshowKey? {
        switch keyCode {
        case 49: return .togglePause
        case 124: return .next
        case 123: return .previous
        case 53: return .exit
        default: return nil
        }
    }
}
