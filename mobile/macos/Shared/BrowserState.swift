// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import Combine
import Foundation
import ImageIO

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


/// Position of the open photo in the viewer's list.
enum ViewerPosition {
    /// Match the whole photo first, then by id. A refreshed copy of the same
    /// photo can differ in other fields; that must not read as position 0.
    static func index(of currentID: String, exactMatch: Int?, ids: [String]) -> Int {
        if let exactMatch { return exactMatch }
        return ids.firstIndex(of: currentID) ?? 0
    }
}

/// Where a tap lands in the iPhone photo viewer, and what it does.
///
/// The outer part of each side is a navigation zone: the outer 22% of the
/// width, and never narrower than 44 pt. A tap there moves to the previous or
/// next photo at once, so a quick second tap moves again and never zooms.
/// Double tap zooms only in the middle. While the photo is zoomed in, a tap
/// never changes photo, so a pan is never interrupted; a double tap anywhere
/// returns to the fitted photo, and a drag pans.
enum ViewerTapZones {
    static let sideFraction: CGFloat = 0.22
    static let minimumSide: CGFloat = 44

    enum Zone: Equatable {
        case previous
        case center
        case next
    }

    enum Action: Equatable {
        case previous
        case next
        case zoom
        case none
    }

    /// Width of one side zone for a viewer of this width.
    static func sideWidth(for width: CGFloat) -> CGFloat {
        guard width > 0 else { return 0 }
        // Keep a middle area even on a very narrow view.
        return min(max(minimumSide, width * sideFraction), width * 0.4)
    }

    static func zone(x: CGFloat, width: CGFloat) -> Zone {
        let side = sideWidth(for: width)
        if x < side { return .previous }
        if x > width - side { return .next }
        return .center
    }

    /// `tapCount` is 1 for a single tap and 2 for a double tap.
    /// A double tap on a side is delivered as two single taps by the viewer,
    /// and this also answers `.previous` or `.next` if it arrives as a double tap
    /// while the photo is fitted, so an edge double tap never zooms.
    static func action(x: CGFloat, width: CGFloat, tapCount: Int, zoomed: Bool) -> Action {
        let place = zone(x: x, width: width)
        if zoomed {
            return tapCount >= 2 ? .zoom : .none
        }
        switch place {
        case .previous:
            return .previous
        case .next:
            return .next
        case .center:
            return tapCount >= 2 ? .zoom : .none
        }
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
              let value = parse(text),
              value.isFinite
        else { return standard }
        return clamp(value)
    }

    /// The saved number always uses a decimal point. An earlier version saved
    /// a comma on Macs whose region writes decimals that way; that is still read.
    static func parse(_ text: String) -> Double? {
        let value = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if let number = Double(value), number.isFinite { return number }
        let parts = value.split(separator: ",", omittingEmptySubsequences: false)
        if parts.count == 2, parts.allSatisfy({ !$0.isEmpty && $0.allSatisfy({ $0.isASCII && $0.isNumber }) }) {
            return Double(parts[0] + "." + parts[1])
        }
        return nil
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
            try (String(describing: clamp(value)) + "\n").write(to: url, atomically: true, encoding: .utf8)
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


/// Owns the slideshow's window, event monitors and cursor. These resources
/// have their own lifetime, separate from playback, and every exit removes
/// whatever remains.
@MainActor
final class SlideshowPresentation {
    private var closeWindow: (() -> Void)?
    private var monitorRemovals: [() -> Void] = []
    private var restoreCursor: (() -> Void)?

    var hasWindow: Bool { closeWindow != nil }
    var hasMonitors: Bool { !monitorRemovals.isEmpty }
    var monitorCount: Int { monitorRemovals.count }
    var isOpen: Bool { closeWindow != nil || !monitorRemovals.isEmpty || restoreCursor != nil }

    func attachWindow(close: @escaping () -> Void) {
        let old = closeWindow
        closeWindow = close
        old?()
    }

    func attachMonitor(remove: @escaping () -> Void) {
        monitorRemovals.append(remove)
    }

    func hideCursor(_ hide: () -> Void, restore: @escaping () -> Void) {
        restoreCursor = restore
        hide()
    }

    func tearDown() {
        let close = closeWindow
        let removals = monitorRemovals
        let restore = restoreCursor
        closeWindow = nil
        monitorRemovals = []
        restoreCursor = nil
        for remove in removals { remove() }
        close?()
        restore?()
    }
}

/// Decoded slideshow images for the current photo and its two neighbors only.
struct SlideshowImageCache {
    private(set) var images: [String: CGImage] = [:]
    private var allowed: Set<String> = []

    subscript(id: String) -> CGImage? { images[id] }

    mutating func retain(_ ids: Set<String>) {
        allowed = ids
        images = images.filter { ids.contains($0.key) }
    }

    mutating func insert(_ image: CGImage, for id: String) {
        guard allowed.contains(id) else { return }
        images[id] = image
    }

    mutating func removeAll() {
        images = [:]
        allowed = []
    }
}

/// Reads only previews and thumbnails saved in Albumen's data folder.
enum SlideshowImages {
    static func decode(_ source: CGImageSource, maxPixel: Int) -> CGImage? {
        guard let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = props[kCGImagePropertyPixelWidth] as? Int,
              let height = props[kCGImagePropertyPixelHeight] as? Int,
              width > 0, height > 0
        else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: min(max(width, height), max(maxPixel, 1)),
            kCGImageSourceShouldCacheImmediately: true,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }

    static func savedImage(id: String, maxPixel: Int) -> CGImage? {
        if let store = PreviewStore.standard(),
           let data = store.data(space: PreviewStore.photoSpace, key: id),
           let source = CGImageSourceCreateWithData(data as CFData, [kCGImageSourceShouldCache: false] as CFDictionary),
           let image = decode(source, maxPixel: maxPixel) {
            return image
        }
        guard let root = try? AlbumenDataFolder.root() else { return nil }
        return thumbnail(dataRoot: root, id: id, maxPixel: maxPixel)
    }

    static func thumbnail(dataRoot: URL, id: String, maxPixel: Int) -> CGImage? {
        let url = ThumbDiskCache.file(dataRoot: dataRoot, id: id)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, [kCGImageSourceShouldCache: false] as CFDictionary) else {
            return nil
        }
        return decode(source, maxPixel: maxPixel)
    }
}

/// The full photo list read from Albumen's data folder while the library on
/// screen is still a summary. It never opens the photo folder.
/// The one precedence rule for the photo grid and for a slideshow started
/// while the library is still a summary. Closures keep the grid's reading
/// cheap: the grid hands over lists it already computed in the background.
enum LibraryGridPhotos {
    static func base(
        searchActive: Bool,
        searched: () -> [LibraryPhoto],
        openDay: String?,
        onDay: (String) -> [LibraryPhoto],
        all: () -> [LibraryPhoto]
    ) -> [LibraryPhoto] {
        if searchActive { return searched() }
        if let day = openDay { return onDay(day) }
        return all()
    }

    /// Backup filter first, then a person, a place, a media type, and finally
    /// an album, smart album or flagged filter.
    static func choose(
        backup: () -> [LibraryPhoto]?,
        base: () -> [LibraryPhoto],
        people: Set<String>?,
        places: Set<String>?,
        mediaSlug: String?,
        media: ([LibraryPhoto], String) -> [LibraryPhoto],
        collectionActive: Bool,
        collection: () -> [LibraryPhoto]
    ) -> [LibraryPhoto] {
        if let photos = backup() { return photos }
        if let people { return base().filter { people.contains($0.id) } }
        if let places { return base().filter { places.contains($0.id) } }
        if let mediaSlug { return media(base(), mediaSlug) }
        if collectionActive { return collection() }
        return base()
    }

    /// Applies a search together with an album, smart album or flagged filter.
    static func filtered(
        _ photos: [LibraryPhoto],
        query: LibrarySearch.Query,
        collection: CollectionQuery,
        marks: [String: PhotoMark],
        albums: [NamedAlbum],
        transcripts: [String: VideoTranscriptSummary]
    ) -> [LibraryPhoto] {
        var result = LibrarySearch.photos(photos, marks: marks, query: query, albums: albums, transcripts: transcripts)
        if collection.flaggedOnly {
            result = result.filter { marks[$0.id]?.flagged == true }
        }
        if !collection.albumMembers.isEmpty || collection.albumFilter {
            let match = AlbumMatch(members: collection.albumMembers)
            result = result.filter { match.contains(id: $0.id, name: $0.name) }
        }
        if collection.smartFilter {
            let ids = Set(collection.smartIDs)
            result = result.filter { ids.contains($0.id) }
        }
        return result
    }
}

struct SlideshowIndex: Sendable {
    var catalog: LibraryCatalogSnapshot
    var document: EventDocument
    var events: [LibraryEvent]
    var marks: [String: PhotoMark] = [:]
    var transcripts: [String: VideoTranscriptSummary] = [:]
    var people: [PeopleCluster] = []
    var albums: AlbumBook = .empty

    init(catalog: LibraryCatalogSnapshot, document: EventDocument = .empty) {
        self.catalog = catalog
        self.document = document
        self.events = document.ops.isEmpty ? catalog.events : EventLayout.apply(photos: catalog.photos, document: document)
    }

    mutating func replaceCatalog(_ catalog: LibraryCatalogSnapshot) {
        self.catalog = catalog
        events = document.ops.isEmpty ? catalog.events : EventLayout.apply(photos: catalog.photos, document: document)
    }

    static func load(dataRoot: URL, libraryPath: String?, filters: Bool) -> SlideshowIndex? {
        if let libraryPath, !libraryPath.isEmpty {
            let file = dataRoot
                .appendingPathComponent("catalog", isDirectory: true)
                .appendingPathComponent(LibraryIdentity.key(libraryPath), isDirectory: true)
                .appendingPathComponent("photos.jsonl")
            guard let text = try? String(contentsOf: file, encoding: .utf8), !text.isEmpty else { return nil }
            let catalog = LibraryCatalogBuilder.snapshot(of: RemoteCatalog.photos(from: text))
            var index = SlideshowIndex(
                catalog: catalog,
                document: OrganizeStore.loadEvents(dataRoot: dataRoot, libraryPath: libraryPath)
            )
            if filters {
                index.marks = AnnotationStore.load(dataRoot: dataRoot, libraryPath: libraryPath)
                index.people = PeopleStore.load(dataRoot: dataRoot, libraryPath: libraryPath).clusters
                if let transcripts = try? VideoTranscriptStore.loadLibraryIndex(dataRoot: dataRoot, libraryRoot: URL(fileURLWithPath: libraryPath)) {
                    index.transcripts = VideoTranscriptStore.summaries(from: transcripts)
                }
            }
            index.albums = OrganizeStore.loadAlbums(dataRoot: dataRoot, libraryPath: libraryPath)
            return index
        }
        guard let snapshot = LibrarySnapshotStore.load(directory: dataRoot), !snapshot.catalog.isEmpty else { return nil }
        var index = SlideshowIndex(
            catalog: LibraryCatalogBuilder.snapshot(of: RemoteCatalog.photos(from: snapshot.catalog)),
            document: OrganizeStore.decodeEvents(snapshot.events.data(using: .utf8))
        )
        index.albums = OrganizeStore.decodeAlbums(snapshot.albums.data(using: .utf8))
        if filters {
            index.marks = AnnotationDecoder.items(from: snapshot.annotations.data(using: .utf8) ?? Data())
            if snapshot.people.utf8.count <= PreparedSavedLibrary.oversizedPeople {
                index.people = PeopleStore.decode((snapshot.people.data(using: .utf8) ?? Data())).clusters
            }
            index.transcripts = VideoTranscriptStore.parseRemoteResponse((snapshot.transcripts.data(using: .utf8) ?? Data()))
        }
        return index
    }

    func choose(_ request: SlideshowIndexRequest) -> (origin: SlideshowOrigin, photos: [LibraryPhoto]) {
        func eventPhotos(_ day: String, in list: [LibraryEvent]) -> [LibraryPhoto] {
            if let event = list.first(where: { $0.id == day }) { return event.photos }
            return catalog.photos(on: day)
        }

        let albumID = request.albumID
        let albumMembers = request.collection.albumMembers.isEmpty
            ? (albums.albums.first(where: { $0.id == albumID })?.members ?? [])
            : request.collection.albumMembers
        var collection = request.collection
        collection.albumMembers = albumMembers

        let named = VisionClusterer.albums(from: request.query.isActive ? people : [])
        // Computed once, because the precedence rule may ask for the same list again.
        var filteredCache: [LibraryPhoto]?
        func filtered() -> [LibraryPhoto] {
            if let filteredCache { return filteredCache }
            let base = request.openDay.map { eventPhotos($0, in: events) } ?? catalog.photos
            let result = LibraryGridPhotos.filtered(
                base, query: request.query, collection: collection,
                marks: marks, albums: named, transcripts: transcripts
            )
            filteredCache = result
            return result
        }

        let view = LibraryGridPhotos.choose(
            backup: {
                request.backupFilter.map { backup in
                    backup == .onMacOnly ? catalog.photos.filter { $0.assetLocalID == nil } : request.backupPhotos
                }
            },
            base: {
                LibraryGridPhotos.base(
                    searchActive: request.query.isActive,
                    searched: { filtered() },
                    openDay: request.openDay,
                    onDay: { eventPhotos($0, in: events) },
                    all: { catalog.photos }
                )
            },
            people: request.people,
            places: request.places,
            mediaSlug: request.mediaSlug,
            media: { MediaKind.filter($0, slug: $1) },
            collectionActive: collection.isActive,
            collection: { filtered() }
        )

        var shownEvents = events
        if request.query.isActive {
            shownEvents = LibrarySearch.events(events, marks: marks, query: request.query, albums: named, transcripts: transcripts)
        }
        // The summary shows one event per day. If the user selected such a day
        // that is no longer a separate event after saved event edits, play that day.
        var selectedEvents = request.selectedEventIDs
        if request.eventsView && !selectedEvents.isEmpty {
            let known = Set(shownEvents.map(\.id))
            for id in selectedEvents where !known.contains(id) {
                let dayPhotos = catalog.photos(on: id == "undated" ? "" : id)
                if !dayPhotos.isEmpty {
                    let kept = request.query.isActive
                        ? LibrarySearch.photos(dayPhotos, marks: marks, query: request.query, albums: named, transcripts: transcripts)
                        : dayPhotos
                    shownEvents.append(LibraryEvent(id: id, day: id, title: id, photos: kept))
                }
            }
            selectedEvents = selectedEvents.intersection(Set(shownEvents.map(\.id)))
            // A selection that no longer exists must not play the entire library.
            if selectedEvents.isEmpty { return (.selection, []) }
        }
        return SlideshowSource.choose(
            view: view,
            selectedPhotoIDs: request.selectedPhotoIDs,
            eventsView: request.eventsView,
            events: shownEvents,
            selectedEventIDs: selectedEvents,
            openEvent: request.openDay != nil,
            albumOpen: request.albumID != nil || request.smartAlbumID != nil
        )
    }
}

/// What the person was looking at when they asked for a slideshow.
struct SlideshowIndexRequest: Sendable {
    var selectedPhotoIDs: Set<String> = []
    var eventsView = false
    var selectedEventIDs: Set<String> = []
    var openDay: String? = nil
    var albumID: String? = nil
    var smartAlbumID: String? = nil
    var query = LibrarySearch.Query(text: "", favoritesOnly: false)
    var collection = CollectionQuery(flaggedOnly: false, albumFilter: false, albumMembers: [], smartFilter: false, smartIDs: [])
    var people: Set<String>? = nil
    var places: Set<String>? = nil
    var mediaSlug: String? = nil
    var backupFilter: BackupStatus? = nil
    var backupPhotos: [LibraryPhoto] = []
}

#if os(macOS)
/// Slideshow playback, timers, loading and presentation. The Mac app supplies
/// the actual window and event monitors; tests drive this same controller.
@MainActor
class SlideshowController: ObservableObject {
    @Published private(set) var playback = SlideshowPlayback()
    @Published private(set) var origin: SlideshowOrigin = .view
    @Published private(set) var currentImage: CGImage?
    @Published private(set) var previousImage: CGImage?
    @Published private(set) var currentIsVideo = false
    @Published private(set) var controlsVisible = true
    @Published private(set) var interval: Double = SlideshowTiming.standard
    @Published private(set) var note: String?
    /// True while the slideshow screen is open, including while its photo list loads.
    @Published private(set) var isPresented = false
    @Published private(set) var isLoadingPhotos = false

    let presentation = SlideshowPresentation()
    var dataRoot: () -> URL? = { try? AlbumenDataFolder.root() }
    var loadImage: (String, Int) async -> CGImage? = { id, maxPixel in
        await Task.detached(priority: .userInitiated) {
            SlideshowImages.savedImage(id: id, maxPixel: maxPixel)
        }.value
    }
    var sleep: (Double) async -> Void = { seconds in
        try? await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
    }

    private var videos: Set<String> = []
    private var cache = SlideshowImageCache()
    private var timer: Task<Void, Never>?
    private var loadTask: Task<Void, Never>?
    private var prefetchTasks: [Task<Void, Never>] = []
    private var preparationTask: Task<Void, Never>?
    private var fadeTask: Task<Void, Never>?
    private var hideTask: Task<Void, Never>?
    private var noteTask: Task<Void, Never>?
    private var loadedInterval = false
    private var libraryPath: String?
    private var displayed = false
    private var maxPixel = 1920

    /// Changes whenever a different slide starts loading or the session ends.
    private var generation = 0
    /// Changes whenever the advance timer is replaced or cancelled.
    private var timerGeneration = 0

    var isActive: Bool { !playback.ended }
    var cachedImageIDs: Set<String> { Set(cache.images.keys) }
    var hasPendingTimer: Bool { timer != nil }

    init() {}

    func noteLibrary(_ path: String?) { libraryPath = path }

    /// Subclasses create the window and install event monitors here.
    func openPresentation() {}
    func screenPixelSize() -> Int { 1920 }

    func start(photos: [LibraryPhoto], origin: SlideshowOrigin) {
        cancelPreparation()
        loadIntervalIfNeeded()
        begin(photos: photos, origin: origin)
    }

    /// Opens the slideshow with progress while the photo list is read from
    /// the saved index. Exiting or starting again cancels this request.
    func prepare(resolve: @escaping () async -> (origin: SlideshowOrigin, photos: [LibraryPhoto])?) {
        cancelPreparation()
        resetSlide()
        loadIntervalIfNeeded()
        playback = SlideshowPlayback()
        clearImages()
        note = nil
        noteTask?.cancel()
        isLoadingPhotos = true
        isPresented = true
        openPresentation()
        maxPixel = screenPixelSize()
        showControls()
        let token = generation
        preparationTask = Task { @MainActor [weak self] in
            let result = await resolve()
            guard let self, !Task.isCancelled, token == self.generation, self.isLoadingPhotos else { return }
            self.preparationTask = nil
            self.isLoadingPhotos = false
            guard let result else {
                self.exit()
                self.showNote("The photo list isn't ready yet. Try the slideshow again in a moment.")
                return
            }
            self.begin(photos: result.photos, origin: result.origin)
        }
    }

    private func begin(photos: [LibraryPhoto], origin: SlideshowOrigin) {
        resetSlide()
        let list = SlideshowSource.unique(photos)
        videos = Set(list.filter { MediaKind.kind(of: $0) == "video" || MediaPlayback.isVideo(name: $0.name) }.map(\.id))
        clearImages()
        self.origin = origin
        var next = SlideshowPlayback()
        next.start(list.map(\.id))
        playback = next
        guard isActive else {
            exit()
            showNote("Nothing to play here yet.")
            return
        }
        note = nil
        noteTask?.cancel()
        isPresented = true
        openPresentation()
        maxPixel = screenPixelSize()
        showControls()
        beginShowingCurrent()
    }

    func togglePause() {
        guard isActive else { return }
        playback.togglePause()
        showControls()
        scheduleTimer()
    }

    func next() {
        guard isActive else { return }
        resetSlide()
        playback.next()
        showControls()
        beginShowingCurrent()
    }

    func previous() {
        guard isActive else { return }
        resetSlide()
        playback.previous()
        showControls()
        beginShowingCurrent()
    }

    /// Always closes the slideshow screen, whether or not playback already ended.
    func exit() {
        cancelPreparation()
        resetSlide()
        playback.exit()
        hideTask?.cancel()
        hideTask = nil
        fadeTask?.cancel()
        fadeTask = nil
        presentation.tearDown()
        isPresented = false
        isLoadingPhotos = false
        clearImages()
        videos = []
    }

    func setInterval(_ value: Double) {
        let v = SlideshowTiming.clamp(value)
        loadedInterval = true
        guard v != interval else { return }
        interval = v
        if let root = dataRoot() {
            SlideshowTiming.save(v, dataRoot: root, libraryPath: libraryPath)
        }
        if displayed { scheduleTimer() }
    }

    func handle(_ key: SlideshowKey) {
        switch key {
        case .togglePause: togglePause()
        case .next: next()
        case .previous: previous()
        case .exit: exit()
        }
    }

    private func loadIntervalIfNeeded() {
        guard !loadedInterval else { return }
        loadedInterval = true
        if let root = dataRoot() {
            interval = SlideshowTiming.load(dataRoot: root)
        }
    }

    private func showNote(_ text: String) {
        note = text
        noteTask?.cancel()
        noteTask = Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 2_500_000_000)
            if !Task.isCancelled { self?.note = nil }
        }
    }

    private func cancelPreparation() {
        preparationTask?.cancel()
        preparationTask = nil
        if isLoadingPhotos {
            isLoadingPhotos = false
            generation += 1
        }
    }

    private func clearImages() {
        currentImage = nil
        previousImage = nil
        cache.removeAll()
        fadeTask?.cancel()
        fadeTask = nil
    }

    private func cancelTimer() {
        timerGeneration += 1
        timer?.cancel()
        timer = nil
    }

    private func resetSlide() {
        generation += 1
        displayed = false
        cancelTimer()
        loadTask?.cancel()
        loadTask = nil
        for task in prefetchTasks { task.cancel() }
        prefetchTasks = []
    }

    private func neighbors() -> (current: String?, next: String?, previous: String?) {
        guard let current = playback.currentID else { return (nil, nil, nil) }
        var forward = playback
        forward.next()
        var backward = playback
        backward.previous()
        return (current, forward.currentID, backward.currentID)
    }

    private func trimCache() {
        let n = neighbors()
        cache.retain(Set([n.current, n.next, n.previous].compactMap { $0 }))
    }

    private func beginShowingCurrent() {
        resetSlide()
        trimCache()
        let token = generation
        loadTask = Task { @MainActor [weak self] in
            await self?.showCurrent(token: token)
        }
    }

    /// Shows the current photo from its saved image, passing over items that have none.
    private func showCurrent(token: Int) async {
        let size = maxPixel
        while token == generation, isPresented, isActive, let id = playback.currentID {
            let image: CGImage?
            if let hit = cache[id] {
                image = hit
            } else {
                image = await loadImage(id, size)
            }
            guard token == generation, isPresented else { return }
            guard let image else {
                playback.markCurrentUnavailable()
                trimCache()
                continue
            }
            cache.insert(image, for: id)
            trimCache()
            if currentImage !== image {
                previousImage = currentImage
                currentImage = image
            }
            fadeTask?.cancel()
            fadeTask = Task { @MainActor [weak self] in
                try? await Task.sleep(nanoseconds: 1_000_000_000)
                if !Task.isCancelled { self?.previousImage = nil }
            }
            currentIsVideo = videos.contains(id)
            displayed = true
            loadTask = nil
            scheduleTimer()
            prefetchNeighbors(token: token)
            return
        }
        if token == generation, isPresented, !isActive {
            let none = playback.count > 0
            exit()
            if none { showNote("No saved previews to play yet.") }
        }
    }

    private func prefetchNeighbors(token: Int) {
        guard playback.count > 1 else { return }
        let n = neighbors()
        let size = maxPixel
        var requested = Set<String>()
        for candidate in [n.next, n.previous] {
            guard let id = candidate, id != n.current, cache[id] == nil, requested.insert(id).inserted else { continue }
            let task = Task { @MainActor [weak self] in
                guard let self, token == self.generation else { return }
                let image = await self.loadImage(id, size)
                guard !Task.isCancelled, token == self.generation, self.isPresented else { return }
                if let image { self.cache.insert(image, for: id) }
            }
            prefetchTasks.append(task)
        }
    }

    private func scheduleTimer() {
        cancelTimer()
        guard isPresented, isActive, playback.playing, displayed else { return }
        let wait = interval
        let token = generation
        let timerToken = timerGeneration
        let sleep = self.sleep
        timer = Task { @MainActor [weak self] in
            await sleep(wait)
            guard let self, !Task.isCancelled,
                  token == self.generation, timerToken == self.timerGeneration,
                  self.isPresented, self.isActive, self.playback.playing
            else { return }
            self.timer = nil
            self.playback.tick()
            self.beginShowingCurrent()
        }
    }

    func hideCursor() {}

    func showControls() {
        controlsVisible = true
        hideTask?.cancel()
        guard isPresented else { return }
        hideTask = Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 2_500_000_000)
            guard let self, !Task.isCancelled, self.isPresented else { return }
            self.controlsVisible = false
            self.hideCursor()
        }
    }
}
#endif
