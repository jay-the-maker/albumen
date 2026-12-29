// SPDX-License-Identifier: Apache-2.0

import Foundation
#if canImport(CryptoKit)
import CryptoKit
#endif
#if os(macOS)
import AVFoundation
import Speech
#endif

/// One timestamped segment of spoken text inside a video.
struct TranscriptSegment: Codable, Hashable, Sendable {
    var start: Double
    var end: Double
    var text: String
}

/// Completion state of a video's transcript sidecar.
enum TranscriptStatus: String, Codable, Hashable, Sendable {
    case ready
    case noSpeech = "no_speech"
    case failed
}

/// Compact searchable transcript kept in memory on Mac and iPhone.
struct VideoTranscriptSummary: Equatable, Hashable, Sendable {
    var fingerprint: String
    var text: String
    var segments: [TranscriptSegment]
    var language: String
}

/// Content-addressed sidecar stored at `<ALBUMEN_HOME>/transcripts/by-sha/<hh>/<sha256>.json`.
struct VideoTranscriptRecord: Codable, Equatable, Sendable {
    var v: Int
    var fingerprint: String
    var status: TranscriptStatus
    var text: String
    var segments: [TranscriptSegment]
    var language: String
    var engine: String
    var engineVersion: String
    var updatedAtMs: Int64
    var attempts: Int
    var nextRetryAtMs: Int64
    var lastError: String?
    var contentSha256: String

    enum CodingKeys: String, CodingKey {
        case v
        case fingerprint
        case status
        case text
        case segments
        case language
        case engine
        case engineVersion = "engine_version"
        case updatedAtMs = "updated_at_ms"
        case attempts
        case nextRetryAtMs = "next_retry_at_ms"
        case lastError = "last_error"
        case contentSha256 = "content_sha256"
    }

    /// Canonical SHA-256 digest matching `mcp/src/transcripts.rs` byte-for-byte.
    func computeContentSha256() -> String {
        var canonical = "\(fingerprint)|\(status.rawValue)|\(language)|\(engine)|\(engineVersion)|\(text)|\(segments.count)"
        for seg in segments {
            let startMs = Int64((seg.start * 1000.0).rounded())
            let endMs = Int64((seg.end * 1000.0).rounded())
            canonical += "\n\(startMs):\(endMs):\(seg.text)"
        }
        return Sha256Hasher.hex(Data(canonical.utf8))
    }

    init(
        v: Int,
        fingerprint: String,
        status: TranscriptStatus,
        text: String,
        segments: [TranscriptSegment],
        language: String,
        engine: String,
        engineVersion: String,
        updatedAtMs: Int64,
        attempts: Int,
        nextRetryAtMs: Int64,
        lastError: String?,
        contentSha256: String
    ) {
        self.v = v
        self.fingerprint = fingerprint
        self.status = status
        self.text = text
        self.segments = segments
        self.language = language
        self.engine = engine
        self.engineVersion = engineVersion
        self.updatedAtMs = updatedAtMs
        self.attempts = attempts
        self.nextRetryAtMs = nextRetryAtMs
        self.lastError = lastError
        self.contentSha256 = contentSha256
    }

    /// A transcript that stored only plain text still loads: missing segment
    /// times decode as an empty list and are filled in by `migrateSegments`.
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        v = try c.decode(Int.self, forKey: .v)
        fingerprint = try c.decode(String.self, forKey: .fingerprint)
        status = try c.decode(TranscriptStatus.self, forKey: .status)
        text = try c.decode(String.self, forKey: .text)
        segments = try c.decodeIfPresent([TranscriptSegment].self, forKey: .segments) ?? []
        language = try c.decode(String.self, forKey: .language)
        engine = try c.decode(String.self, forKey: .engine)
        engineVersion = try c.decode(String.self, forKey: .engineVersion)
        updatedAtMs = try c.decode(Int64.self, forKey: .updatedAtMs)
        attempts = try c.decodeIfPresent(Int.self, forKey: .attempts) ?? 0
        nextRetryAtMs = try c.decodeIfPresent(Int64.self, forKey: .nextRetryAtMs) ?? 0
        lastError = try c.decodeIfPresent(String.self, forKey: .lastError)
        contentSha256 = try c.decodeIfPresent(String.self, forKey: .contentSha256) ?? ""
    }

    func isValid(expectedFingerprint: String) -> Bool {
        guard v == 1,
              VideoTranscriptStore.isValidFingerprint(expectedFingerprint),
              fingerprint == expectedFingerprint,
              !contentSha256.isEmpty
        else { return false }
        return contentSha256 == computeContentSha256()
    }
}

/// One path entry in `<ALBUMEN_HOME>/transcripts/libraries/<library-key>.json`.
struct LibraryTranscriptEntry: Codable, Equatable, Sendable {
    var fingerprint: String
    var size: UInt64
    var mtimeMs: Int64
    var status: TranscriptStatus
    var text: String
    var segments: [TranscriptSegment]
    var language: String
    var updatedAtMs: Int64

    enum CodingKeys: String, CodingKey {
        case fingerprint
        case size
        case mtimeMs = "mtime_ms"
        case status
        case text
        case segments
        case language
        case updatedAtMs = "updated_at_ms"
    }
}

extension LibraryTranscriptEntry {
    init(
        fingerprint: String,
        size: UInt64,
        mtimeMs: Int64,
        status: TranscriptStatus,
        text: String,
        segments: [TranscriptSegment],
        language: String,
        updatedAtMs: Int64
    ) {
        self.fingerprint = fingerprint
        self.size = size
        self.mtimeMs = mtimeMs
        self.status = status
        self.text = text
        self.segments = segments
        self.language = language
        self.updatedAtMs = updatedAtMs
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        fingerprint = try c.decode(String.self, forKey: .fingerprint)
        size = try c.decodeIfPresent(UInt64.self, forKey: .size) ?? 0
        mtimeMs = try c.decodeIfPresent(Int64.self, forKey: .mtimeMs) ?? 0
        status = try c.decode(TranscriptStatus.self, forKey: .status)
        text = try c.decodeIfPresent(String.self, forKey: .text) ?? ""
        segments = try c.decodeIfPresent([TranscriptSegment].self, forKey: .segments) ?? []
        language = try c.decodeIfPresent(String.self, forKey: .language) ?? ""
        updatedAtMs = try c.decodeIfPresent(Int64.self, forKey: .updatedAtMs) ?? 0
    }
}

struct LibraryTranscriptIndex: Codable, Equatable, Sendable {
    var v: Int
    var items: [String: LibraryTranscriptEntry]

    static let empty = LibraryTranscriptIndex(v: 1, items: [:])
}

/// Pluggable local transcription engine interface.
///
/// On macOS, `AppleOnDeviceTranscriptionEngine` uses the OS's built-in on-device
/// Speech framework with zero installs. Tests inject deterministic mock engines,
/// and other platforms can plug in local engines without changing storage or search.
struct VideoTranscriptionOutput: Equatable, Sendable {
    var text: String
    var segments: [TranscriptSegment]
    var language: String
}

protocol VideoTranscriptionEngine: Sendable {
    var engineID: String { get }
    var engineVersion: String { get }
    func isAvailable() async -> Bool
    func transcribe(videoURL: URL, localeIdentifier: String?) async throws -> VideoTranscriptionOutput
}

/// Scheduling, throttling, and retry policy for background video transcription.
enum VideoTranscriptionPolicy {
    static let defaultThrottleDelayMs: UInt64 = 250
    static let defaultTaskPriority: TaskPriority = .background

    /// On by default (R7). Set `ALBUMEN_TRANSCRIBE=0` to disable.
    static func isEnabled(environment: [String: String] = ProcessInfo.processInfo.environment) -> Bool {
        guard let raw = environment["ALBUMEN_TRANSCRIBE"]?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased(),
              !raw.isEmpty
        else { return true }
        return raw != "0" && raw != "false" && raw != "off" && raw != "no"
    }

    /// Exponential retry backoff for transient failures (R8):
    /// 1 min, 5 min, 30 min, 2 hr, 12 hr, capped at 24 hr.
    static func retryDelayMs(attempts: Int) -> Int64 {
        let scheduleSeconds: [Int64] = [60, 300, 1_800, 7_200, 43_200, 86_400]
        let clamped = max(1, attempts)
        let index = min(clamped - 1, scheduleSeconds.count - 1)
        return scheduleSeconds[index] * 1_000
    }
}

/// Reads and writes transcript sidecars strictly inside Albumen's data folder.
enum VideoTranscriptStore {
    enum StoreError: LocalizedError {
        case dataFolderInsideLibrary
        case invalidFingerprint

        var errorDescription: String? {
            switch self {
            case .dataFolderInsideLibrary:
                return "Transcript storage cannot live inside the photo library folder."
            case .invalidFingerprint:
                return "Video fingerprint must be a 64-character lowercase SHA-256 hex digest."
            }
        }
    }

    static func isValidFingerprint(_ value: String) -> Bool {
        guard value.count == 64 else { return false }
        for byte in value.utf8 {
            let isDigit = byte >= 0x30 && byte <= 0x39
            let isLowerHex = byte >= 0x61 && byte <= 0x66
            if !isDigit && !isLowerHex { return false }
        }
        return true
    }

    static func transcriptsRoot(dataRoot: URL, libraryRoot: URL) throws -> URL {
        if AlbumenDataFolder.isInside(library: libraryRoot, data: dataRoot) {
            throw StoreError.dataFolderInsideLibrary
        }
        return dataRoot.appendingPathComponent("transcripts", isDirectory: true)
    }

    static func sidecarURL(dataRoot: URL, libraryRoot: URL, fingerprint: String) throws -> URL {
        guard isValidFingerprint(fingerprint) else {
            throw StoreError.invalidFingerprint
        }
        let root = try transcriptsRoot(dataRoot: dataRoot, libraryRoot: libraryRoot)
        let prefix = String(fingerprint.prefix(2))
        return root
            .appendingPathComponent("by-sha", isDirectory: true)
            .appendingPathComponent(prefix, isDirectory: true)
            .appendingPathComponent("\(fingerprint).json")
    }

    static func libraryIndexURL(dataRoot: URL, libraryRoot: URL) throws -> URL {
        let root = try transcriptsRoot(dataRoot: dataRoot, libraryRoot: libraryRoot)
        let key = LibraryIdentity.key(libraryRoot.path)
        return root
            .appendingPathComponent("libraries", isDirectory: true)
            .appendingPathComponent("\(key).json")
    }

    enum SidecarLoadResult: Equatable {
        case missing
        case corrupted
        case valid(VideoTranscriptRecord)
    }

    static func loadSidecar(dataRoot: URL, libraryRoot: URL, fingerprint: String) throws -> SidecarLoadResult {
        let url = try sidecarURL(dataRoot: dataRoot, libraryRoot: libraryRoot, fingerprint: fingerprint)
        guard FileManager.default.fileExists(atPath: url.path) else {
            return .missing
        }
        guard let data = try? Data(contentsOf: url),
              let record = try? JSONDecoder().decode(VideoTranscriptRecord.self, from: data),
              record.isValid(expectedFingerprint: fingerprint)
        else {
            return .corrupted
        }
        return .valid(record)
    }

    @discardableResult
    static func saveSidecar(_ record: VideoTranscriptRecord, dataRoot: URL, libraryRoot: URL) throws -> URL {
        let url = try sidecarURL(dataRoot: dataRoot, libraryRoot: libraryRoot, fingerprint: record.fingerprint)
        var stamped = record
        stamped.v = 1
        stamped.contentSha256 = stamped.computeContentSha256()
        try writeJSONAtomic(stamped, to: url)
        return url
    }

    static func loadLibraryIndex(dataRoot: URL, libraryRoot: URL) throws -> LibraryTranscriptIndex {
        let url = try libraryIndexURL(dataRoot: dataRoot, libraryRoot: libraryRoot)
        guard FileManager.default.fileExists(atPath: url.path),
              let data = try? Data(contentsOf: url),
              let index = try? JSONDecoder().decode(LibraryTranscriptIndex.self, from: data),
              index.v == 1
        else {
            return .empty
        }
        return index
    }

    @discardableResult
    static func saveLibraryIndex(_ index: LibraryTranscriptIndex, dataRoot: URL, libraryRoot: URL) throws -> URL {
        let url = try libraryIndexURL(dataRoot: dataRoot, libraryRoot: libraryRoot)
        var stamped = index
        stamped.v = 1
        try writeJSONAtomic(stamped, to: url)
        return url
    }

    /// Streams a video file in 1 MiB chunks to compute its full SHA-256 fingerprint
    /// without reading the entire file into memory.
    static func streamingSHA256(of fileURL: URL) throws -> String {
        let handle = try FileHandle(forReadingFrom: fileURL)
        defer { try? handle.close() }
        let chunkSize = 1 << 20
        #if canImport(CryptoKit)
        var hasher = SHA256()
        while true {
            let chunk = try handle.read(upToCount: chunkSize) ?? Data()
            if chunk.isEmpty { break }
            hasher.update(data: chunk)
        }
        return hasher.finalize().map { String(format: "%02x", $0) }.joined()
        #else
        var hasher = Sha256Hasher()
        while true {
            let chunk = try handle.read(upToCount: chunkSize) ?? Data()
            if chunk.isEmpty { break }
            hasher.update(chunk)
        }
        return hasher.hex()
        #endif
    }

    /// One segment covering the whole text from the start, for a ready
    /// transcript that stored plain text without segment times.
    static func filledSegments(
        status: TranscriptStatus,
        text: String,
        segments: [TranscriptSegment]
    ) -> [TranscriptSegment] {
        guard status == .ready, segments.isEmpty else { return segments }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return segments }
        return [TranscriptSegment(start: 0, end: 0, text: trimmed)]
    }

    /// Adds segment times to stored transcripts that have none, in the
    /// sidecars and the library index under the data folder. Idempotent: a
    /// second run rewrites nothing. Returns how many records changed.
    @discardableResult
    static func migrateSegments(dataRoot: URL, libraryRoot: URL) throws -> Int {
        let root = try transcriptsRoot(dataRoot: dataRoot, libraryRoot: libraryRoot)
        var changed = 0
        let bySha = root.appendingPathComponent("by-sha", isDirectory: true)
        let fm = FileManager.default
        if let shards = try? fm.contentsOfDirectory(at: bySha, includingPropertiesForKeys: nil) {
            for shard in shards {
                guard let files = try? fm.contentsOfDirectory(at: shard, includingPropertiesForKeys: nil) else {
                    continue
                }
                for file in files where file.pathExtension == "json" {
                    let fingerprint = file.deletingPathExtension().lastPathComponent
                    guard isValidFingerprint(fingerprint),
                          let data = try? Data(contentsOf: file),
                          var record = try? JSONDecoder().decode(VideoTranscriptRecord.self, from: data),
                          record.isValid(expectedFingerprint: fingerprint)
                    else { continue }
                    let filled = filledSegments(status: record.status, text: record.text, segments: record.segments)
                    if filled != record.segments {
                        record.segments = filled
                        try saveSidecar(record, dataRoot: dataRoot, libraryRoot: libraryRoot)
                        changed += 1
                    }
                }
            }
        }
        var index = try loadLibraryIndex(dataRoot: dataRoot, libraryRoot: libraryRoot)
        var indexChanged = false
        for (path, entry) in index.items {
            let filled = filledSegments(status: entry.status, text: entry.text, segments: entry.segments)
            if filled != entry.segments {
                var updated = entry
                updated.segments = filled
                index.items[path] = updated
                indexChanged = true
                changed += 1
            }
        }
        if indexChanged {
            try saveLibraryIndex(index, dataRoot: dataRoot, libraryRoot: libraryRoot)
        }
        return changed
    }

    /// Parses the JSON returned by `GET /v1/transcripts`.
    static func parseRemoteResponse(_ data: Data) -> [String: VideoTranscriptSummary] {
        guard !data.isEmpty,
              let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let items = root["items"] as? [[String: Any]]
        else { return [:] }
        var out: [String: VideoTranscriptSummary] = [:]
        out.reserveCapacity(items.count)
        for item in items {
            guard let path = item["path"] as? String, !path.isEmpty,
                  let text = item["text"] as? String, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            else { continue }
            let fingerprint = item["fingerprint"] as? String ?? ""
            let language = item["language"] as? String ?? ""
            let rawSegments = item["segments"] as? [[String: Any]] ?? []
            var segments: [TranscriptSegment] = []
            segments.reserveCapacity(rawSegments.count)
            for seg in rawSegments {
                if let start = doubleValue(seg["start"]),
                   let end = doubleValue(seg["end"]),
                   let segText = seg["text"] as? String
                {
                    segments.append(TranscriptSegment(start: start, end: end, text: segText))
                }
            }
            out[path] = VideoTranscriptSummary(
                fingerprint: fingerprint,
                text: text,
                segments: filledSegments(status: .ready, text: text, segments: segments),
                language: language
            )
        }
        return out
    }

    /// The transcription status line the library computer reports in
    /// `GET /v1/transcripts`, for example "Transcription: needs a speech engine".
    static func parseRemoteStatus(_ data: Data) -> String {
        guard !data.isEmpty,
              let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let status = root["transcription"] as? [String: Any],
              let label = status["label"] as? String
        else { return "" }
        return label
    }

    static func summaries(from index: LibraryTranscriptIndex) -> [String: VideoTranscriptSummary] {
        var out: [String: VideoTranscriptSummary] = [:]
        for (path, entry) in index.items {
            guard entry.status == .ready,
                  !entry.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            else { continue }
            out[path] = VideoTranscriptSummary(
                fingerprint: entry.fingerprint,
                text: entry.text,
                segments: filledSegments(status: entry.status, text: entry.text, segments: entry.segments),
                language: entry.language
            )
        }
        return out
    }

    private static func doubleValue(_ value: Any?) -> Double? {
        if let d = value as? Double { return d }
        if let i = value as? Int { return Double(i) }
        if let n = value as? NSNumber { return n.doubleValue }
        return nil
    }

    private static func writeJSONAtomic<T: Encodable>(_ value: T, to url: URL) throws {
        let dir = url.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        var data = try encoder.encode(value)
        data.append(0x0a)
        let temp = dir.appendingPathComponent(".\(url.lastPathComponent).\(UUID().uuidString).tmp")
        do {
            try data.write(to: temp, options: .atomic)
            if FileManager.default.fileExists(atPath: url.path) {
                _ = try FileManager.default.replaceItemAt(url, withItemAt: temp)
            } else {
                try FileManager.default.moveItem(at: temp, to: url)
            }
        } catch {
            try? FileManager.default.removeItem(at: temp)
            throw error
        }
    }
}

/// One video candidate in a library pass.
struct VideoTranscriptionCandidate: Sendable {
    var relativePath: String
    var fileURL: URL
}

/// Outcome counters from one incremental transcription pass.
struct VideoTranscriptionPassReport: Equatable, Sendable {
    var transcribed: Int = 0
    var reusedByFingerprint: Int = 0
    var skippedUnchanged: Int = 0
    var skippedBackoff: Int = 0
    var noSpeech: Int = 0
    var failed: Int = 0
    var rebuiltCorrupted: Int = 0
    var engineUnavailable: Bool = false
    var summaries: [String: VideoTranscriptSummary] = [:]
}

/// Runs one transcription pass at a time across library windows. A new pass
/// cancels the previous one and waits until it has saved its index, so two
/// passes never write over each other or transcribe the same video together.
@MainActor
final class VideoTranscriptionQueue {
    static let shared = VideoTranscriptionQueue()
    private var tail: Task<Void, Never>?

    @discardableResult
    func enqueue(_ work: @escaping @Sendable () async -> Void) -> Task<Void, Never> {
        let previous = tail
        previous?.cancel()
        let task = Task.detached(priority: VideoTranscriptionPolicy.defaultTaskPriority) {
            await previous?.value
            guard !Task.isCancelled else { return }
            await work()
        }
        tail = task
        return task
    }
}

/// Incremental, resumable, fingerprint-keyed video transcription worker.
enum VideoTranscriptionIndexer {
    static func runPass(
        videos: [VideoTranscriptionCandidate],
        libraryRoot: URL,
        dataRoot: URL,
        engine: VideoTranscriptionEngine,
        localeIdentifier: String? = nil,
        throttleDelayMs: UInt64 = VideoTranscriptionPolicy.defaultThrottleDelayMs,
        nowMs: @Sendable () -> Int64 = { Int64(Date().timeIntervalSince1970 * 1000) },
        onProgress: (@Sendable ([String: VideoTranscriptSummary]) -> Void)? = nil
    ) async throws -> VideoTranscriptionPassReport {
        _ = try VideoTranscriptStore.transcriptsRoot(dataRoot: dataRoot, libraryRoot: libraryRoot)
        var index = try VideoTranscriptStore.loadLibraryIndex(dataRoot: dataRoot, libraryRoot: libraryRoot)
        var report = VideoTranscriptionPassReport()
        var indexDirty = false
        var checkedEngineAvailability: Bool? = nil

        for video in videos {
            if Task.isCancelled { break }
            guard let attrs = try? FileManager.default.attributesOfItem(atPath: video.fileURL.path),
                  let fileSize = (attrs[.size] as? NSNumber)?.uint64Value
            else { continue }
            let mtimeMs: Int64 = {
                if let date = attrs[.modificationDate] as? Date {
                    return Int64((date.timeIntervalSince1970 * 1000.0).rounded())
                }
                return 0
            }()
            let now = nowMs()

            // Fast path: unchanged (size, mtime) with a valid sidecar skips hashing and transcription.
            if let existing = index.items[video.relativePath],
               existing.size == fileSize,
               existing.mtimeMs == mtimeMs,
               VideoTranscriptStore.isValidFingerprint(existing.fingerprint)
            {
                let loaded = try VideoTranscriptStore.loadSidecar(
                    dataRoot: dataRoot,
                    libraryRoot: libraryRoot,
                    fingerprint: existing.fingerprint
                )
                switch loaded {
                case let .valid(rec):
                    if rec.status == .ready || rec.status == .noSpeech {
                        report.skippedUnchanged += 1
                        continue
                    }
                    if rec.status == .failed, rec.nextRetryAtMs > now {
                        report.skippedBackoff += 1
                        continue
                    }
                case .corrupted:
                    report.rebuiltCorrupted += 1
                case .missing:
                    break
                }
            }

            guard let fingerprint = try? VideoTranscriptStore.streamingSHA256(of: video.fileURL) else {
                continue
            }

            // Content-addressed reuse: moved/renamed videos keep their transcript with zero engine work.
            let sidecarState = try VideoTranscriptStore.loadSidecar(
                dataRoot: dataRoot,
                libraryRoot: libraryRoot,
                fingerprint: fingerprint
            )
            var previousAttempts = 0
            switch sidecarState {
            case let .valid(rec):
                if rec.status == .ready || rec.status == .noSpeech {
                    index.items[video.relativePath] = LibraryTranscriptEntry(
                        fingerprint: fingerprint,
                        size: fileSize,
                        mtimeMs: mtimeMs,
                        status: rec.status,
                        text: rec.text,
                        segments: rec.segments,
                        language: rec.language,
                        updatedAtMs: rec.updatedAtMs
                    )
                    indexDirty = true
                    report.reusedByFingerprint += 1
                    continue
                }
                if rec.status == .failed {
                    if rec.nextRetryAtMs > now {
                        report.skippedBackoff += 1
                        continue
                    }
                    previousAttempts = rec.attempts
                }
            case .corrupted:
                // Avoid double-counting if fast path already noted corruption for this same file.
                if index.items[video.relativePath]?.fingerprint != fingerprint {
                    report.rebuiltCorrupted += 1
                }
            case .missing:
                break
            }

            // Degrade quietly if the engine is unavailable on this host/locale (R7).
            if checkedEngineAvailability == nil {
                checkedEngineAvailability = await engine.isAvailable()
            }
            guard checkedEngineAvailability == true else {
                report.engineUnavailable = true
                break
            }

            let attemptNumber = previousAttempts + 1
            do {
                let output = try await engine.transcribe(
                    videoURL: video.fileURL,
                    localeIdentifier: localeIdentifier
                )
                let cleanedText = output.text.trimmingCharacters(in: .whitespacesAndNewlines)
                let status: TranscriptStatus = cleanedText.isEmpty ? .noSpeech : .ready
                let record = VideoTranscriptRecord(
                    v: 1,
                    fingerprint: fingerprint,
                    status: status,
                    text: cleanedText,
                    segments: status == .ready ? output.segments : [],
                    language: output.language,
                    engine: engine.engineID,
                    engineVersion: engine.engineVersion,
                    updatedAtMs: now,
                    attempts: attemptNumber,
                    nextRetryAtMs: 0,
                    lastError: nil,
                    contentSha256: ""
                )
                try VideoTranscriptStore.saveSidecar(record, dataRoot: dataRoot, libraryRoot: libraryRoot)
                index.items[video.relativePath] = LibraryTranscriptEntry(
                    fingerprint: fingerprint,
                    size: fileSize,
                    mtimeMs: mtimeMs,
                    status: status,
                    text: record.text,
                    segments: record.segments,
                    language: record.language,
                    updatedAtMs: now
                )
                indexDirty = true
                if status == .ready {
                    report.transcribed += 1
                } else {
                    report.noSpeech += 1
                }
            } catch {
                let backoff = VideoTranscriptionPolicy.retryDelayMs(attempts: attemptNumber)
                let record = VideoTranscriptRecord(
                    v: 1,
                    fingerprint: fingerprint,
                    status: .failed,
                    text: "",
                    segments: [],
                    language: localeIdentifier ?? Locale.current.identifier,
                    engine: engine.engineID,
                    engineVersion: engine.engineVersion,
                    updatedAtMs: now,
                    attempts: attemptNumber,
                    nextRetryAtMs: now + backoff,
                    lastError: String(describing: error),
                    contentSha256: ""
                )
                try VideoTranscriptStore.saveSidecar(record, dataRoot: dataRoot, libraryRoot: libraryRoot)
                index.items[video.relativePath] = LibraryTranscriptEntry(
                    fingerprint: fingerprint,
                    size: fileSize,
                    mtimeMs: mtimeMs,
                    status: .failed,
                    text: "",
                    segments: [],
                    language: record.language,
                    updatedAtMs: now
                )
                indexDirty = true
                report.failed += 1
            }

            if indexDirty {
                try VideoTranscriptStore.saveLibraryIndex(index, dataRoot: dataRoot, libraryRoot: libraryRoot)
                indexDirty = false
                onProgress?(VideoTranscriptStore.summaries(from: index))
            }

            if throttleDelayMs > 0 {
                try? await Task.sleep(nanoseconds: throttleDelayMs * 1_000_000)
            }
        }

        if indexDirty {
            try VideoTranscriptStore.saveLibraryIndex(index, dataRoot: dataRoot, libraryRoot: libraryRoot)
        }
        report.summaries = VideoTranscriptStore.summaries(from: index)
        return report
    }
}

#if os(macOS)
/// Built-in macOS on-device speech recognition engine.
///
/// Uses Apple's `SpeechAnalyzer` / `SpeechTranscriber` on macOS 26+ (100% on-device,
/// preinstalled OS assets, zero permission prompts) and falls back to `SFSpeechRecognizer`
/// with `requiresOnDeviceRecognition = true` on macOS 14–25 when already authorized.
struct AppleOnDeviceTranscriptionEngine: VideoTranscriptionEngine {
    let engineID: String = {
        if #available(macOS 26.0, *) {
            return "apple-speech-analyzer"
        }
        return "apple-sf-speech-recognizer"
    }()
    let engineVersion = "1"

    func isAvailable() async -> Bool {
        if #available(macOS 26.0, *) {
            return await isSpeechAnalyzerAvailable(localeIdentifier: nil)
        }
        return isLegacyRecognizerAvailable(localeIdentifier: nil)
    }

    func transcribe(videoURL: URL, localeIdentifier: String?) async throws -> VideoTranscriptionOutput {
        // Check for an audio track first so silent/video-only files complete cleanly as no_speech.
        let asset = AVURLAsset(url: videoURL)
        let audioTracks = try await asset.loadTracks(withMediaType: .audio)
        if audioTracks.isEmpty {
            return VideoTranscriptionOutput(
                text: "",
                segments: [],
                language: localeIdentifier ?? Locale.current.identifier
            )
        }

        if #available(macOS 26.0, *) {
            return try await transcribeWithSpeechAnalyzer(videoURL: videoURL, localeIdentifier: localeIdentifier)
        }
        return try await transcribeWithLegacyRecognizer(videoURL: videoURL, localeIdentifier: localeIdentifier)
    }

    @available(macOS 26.0, *)
    private func resolveAnalyzerLocale(_ requested: String?) async -> Locale? {
        let candidates: [Locale] = [
            requested.map(Locale.init(identifier:)),
            Locale.current,
            Locale(identifier: "en_US"),
        ].compactMap { $0 }
        for candidate in candidates {
            if let matched = await SpeechTranscriber.supportedLocale(equivalentTo: candidate) {
                let transcriber = SpeechTranscriber(
                    locale: matched,
                    preset: .timeIndexedTranscriptionWithAlternatives
                )
                if await AssetInventory.status(forModules: [transcriber]) == .installed {
                    return matched
                }
            }
        }
        if let firstInstalled = await SpeechTranscriber.installedLocales.first {
            return firstInstalled
        }
        return nil
    }

    @available(macOS 26.0, *)
    private func isSpeechAnalyzerAvailable(localeIdentifier: String?) async -> Bool {
        await resolveAnalyzerLocale(localeIdentifier) != nil
    }

    @available(macOS 26.0, *)
    private func transcribeWithSpeechAnalyzer(
        videoURL: URL,
        localeIdentifier: String?
    ) async throws -> VideoTranscriptionOutput {
        guard let locale = await resolveAnalyzerLocale(localeIdentifier) else {
            return VideoTranscriptionOutput(
                text: "",
                segments: [],
                language: localeIdentifier ?? Locale.current.identifier
            )
        }
        let transcriber = SpeechTranscriber(
            locale: locale,
            preset: .timeIndexedTranscriptionWithAlternatives
        )
        let analyzer = SpeechAnalyzer(modules: [transcriber])
        let audioFile = try AVAudioFile(forReading: videoURL)

        async let collectedSegments: [TranscriptSegment] = {
            var out: [TranscriptSegment] = []
            for try await result in transcriber.results {
                if result.isFinal {
                    let piece = String(result.text.characters)
                    let trimmed = piece.trimmingCharacters(in: .whitespacesAndNewlines)
                    guard !trimmed.isEmpty else { continue }
                    let start = max(0, result.range.start.seconds.isFinite ? result.range.start.seconds : 0)
                    let duration = result.range.duration.seconds.isFinite ? max(0, result.range.duration.seconds) : 0
                    out.append(TranscriptSegment(start: start, end: start + duration, text: trimmed))
                }
            }
            return out
        }()

        if let lastTime = try await analyzer.analyzeSequence(from: audioFile) {
            try await analyzer.finalizeAndFinish(through: lastTime)
        } else {
            await analyzer.cancelAndFinishNow()
        }

        let segments = try await collectedSegments
        let fullText = segments.map(\.text).joined(separator: " ")
        return VideoTranscriptionOutput(
            text: fullText,
            segments: segments,
            language: locale.identifier
        )
    }

    private func isLegacyRecognizerAvailable(localeIdentifier: String?) -> Bool {
        guard SFSpeechRecognizer.authorizationStatus() == .authorized else { return false }
        let locale = localeIdentifier.map(Locale.init(identifier:)) ?? Locale.current
        guard let recognizer = SFSpeechRecognizer(locale: locale) ?? SFSpeechRecognizer(locale: Locale(identifier: "en_US")) else {
            return false
        }
        return recognizer.isAvailable && recognizer.supportsOnDeviceRecognition
    }

    private func transcribeWithLegacyRecognizer(
        videoURL: URL,
        localeIdentifier: String?
    ) async throws -> VideoTranscriptionOutput {
        guard SFSpeechRecognizer.authorizationStatus() == .authorized else {
            return VideoTranscriptionOutput(text: "", segments: [], language: localeIdentifier ?? Locale.current.identifier)
        }
        let locale = localeIdentifier.map(Locale.init(identifier:)) ?? Locale.current
        guard let recognizer = SFSpeechRecognizer(locale: locale) ?? SFSpeechRecognizer(locale: Locale(identifier: "en_US")),
              recognizer.isAvailable,
              recognizer.supportsOnDeviceRecognition
        else {
            return VideoTranscriptionOutput(text: "", segments: [], language: locale.identifier)
        }
        let request = SFSpeechURLRecognitionRequest(url: videoURL)
        request.requiresOnDeviceRecognition = true
        request.shouldReportPartialResults = false
        return try await withCheckedThrowingContinuation { continuation in
            var resumed = false
            recognizer.recognitionTask(with: request) { result, error in
                guard !resumed else { return }
                if let error {
                    resumed = true
                    continuation.resume(throwing: error)
                    return
                }
                if let result, result.isFinal {
                    resumed = true
                    let segments = result.bestTranscription.segments.map { seg in
                        TranscriptSegment(
                            start: seg.timestamp,
                            end: seg.timestamp + seg.duration,
                            text: seg.substring
                        )
                    }
                    continuation.resume(returning: VideoTranscriptionOutput(
                        text: result.bestTranscription.formattedString,
                        segments: segments,
                        language: recognizer.locale.identifier
                    ))
                }
            }
        }
    }
}
#endif

