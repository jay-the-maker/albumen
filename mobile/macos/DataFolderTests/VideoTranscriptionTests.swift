// SPDX-License-Identifier: Apache-2.0

import Foundation
import XCTest
@testable import AlbumenFolder

private final class MockTranscriptionEngine: VideoTranscriptionEngine, @unchecked Sendable {
    let engineID = "mock-engine"
    let engineVersion = "1"
    private let lock = NSLock()
    private var _available: Bool
    private var _calls: Int = 0
    private var _handler: @Sendable (URL, Int) throws -> VideoTranscriptionOutput

    init(
        available: Bool = true,
        handler: @escaping @Sendable (URL, Int) throws -> VideoTranscriptionOutput
    ) {
        self._available = available
        self._handler = handler
    }

    var callCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return _calls
    }

    func setHandler(_ handler: @escaping @Sendable (URL, Int) throws -> VideoTranscriptionOutput) {
        lock.lock()
        _handler = handler
        lock.unlock()
    }

    private func readAvailable() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return _available
    }

    func isAvailable() async -> Bool {
        readAvailable()
    }

    func transcribe(videoURL: URL, localeIdentifier: String?) async throws -> VideoTranscriptionOutput {
        let (callIndex, handler) = { () -> (Int, @Sendable (URL, Int) throws -> VideoTranscriptionOutput) in
            lock.lock()
            defer { lock.unlock() }
            _calls += 1
            return (_calls, _handler)
        }()
        return try handler(videoURL, callIndex)
    }
}

private enum MockEngineFailure: Error {
    case transient
}

final class VideoTranscriptionTests: XCTestCase {
    private func makeTempPair() throws -> (root: URL, library: URL, data: URL) {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-transcribe-test-\(UUID().uuidString)", isDirectory: true)
        let library = root.appendingPathComponent("library", isDirectory: true)
        let data = root.appendingPathComponent("data", isDirectory: true)
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: data, withIntermediateDirectories: true)
        addTeardownBlock {
            try? FileManager.default.removeItem(at: root)
        }
        return (root, library, data)
    }

    private func listRelativeFiles(in directory: URL) throws -> Set<String> {
        let base = directory.resolvingSymlinksInPath().standardizedFileURL.path
        let fm = FileManager.default
        guard let enumerator = fm.enumerator(at: directory, includingPropertiesForKeys: [.isRegularFileKey]) else {
            return []
        }
        var out: Set<String> = []
        for case let url as URL in enumerator {
            let values = try url.resourceValues(forKeys: [.isRegularFileKey])
            if values.isRegularFile == true {
                let path = url.resolvingSymlinksInPath().standardizedFileURL.path
                let rel = path.hasPrefix(base + "/") ? String(path.dropFirst(base.count + 1)) : path
                out.insert(rel)
            }
        }
        return out
    }

    func testRerunningPassIsIdempotentByFingerprintAndSkipsUnchanged() async throws {
        let (_, library, data) = try makeTempPair()
        let videoURL = library.appendingPathComponent("clip.mp4")
        try Data("synthetic-video-bytes-001".utf8).write(to: videoURL)
        let beforeLibraryFiles = try listRelativeFiles(in: library)

        let engine = MockTranscriptionEngine { _, _ in
            VideoTranscriptionOutput(
                text: "Golden retriever chasing a tennis ball on the beach",
                segments: [TranscriptSegment(start: 0.4, end: 2.8, text: "Golden retriever chasing a tennis ball")],
                language: "en_US"
            )
        }

        let candidate = VideoTranscriptionCandidate(relativePath: "clip.mp4", fileURL: videoURL)
        let first = try await VideoTranscriptionIndexer.runPass(
            videos: [candidate],
            libraryRoot: library,
            dataRoot: data,
            engine: engine,
            throttleDelayMs: 0
        )
        XCTAssertEqual(first.transcribed, 1)
        XCTAssertEqual(engine.callCount, 1)
        XCTAssertEqual(try listRelativeFiles(in: library), beforeLibraryFiles, "R2: library folder must stay untouched")

        // Search finds the video by spoken phrase and produces a snippet.
        let photo = LibraryPhoto(id: "clip.mp4", name: "clip.mp4", date: nil, day: "2026-05-01", fileURL: videoURL, assetLocalID: nil, kind: "video")
        let query = LibrarySearch.Query(text: "tennis ball", favoritesOnly: false)
        let matches = LibrarySearch.photos([photo], marks: [:], query: query, transcripts: first.summaries)
        XCTAssertEqual(matches.map(\.id), ["clip.mp4"])
        let snippet = LibrarySearch.transcriptSnippet(for: "clip.mp4", query: query, transcripts: first.summaries)
        XCTAssertNotNil(snippet)
        XCTAssertTrue(snippet?.text.lowercased().contains("tennis ball") == true)
        XCTAssertEqual(snippet?.startSeconds ?? -1, 0.4, accuracy: 0.01)

        // Second pass skips unchanged file with 0 engine calls.
        let second = try await VideoTranscriptionIndexer.runPass(
            videos: [candidate],
            libraryRoot: library,
            dataRoot: data,
            engine: engine,
            throttleDelayMs: 0
        )
        XCTAssertEqual(second.transcribed, 0)
        XCTAssertEqual(second.skippedUnchanged, 1)
        XCTAssertEqual(engine.callCount, 1)
    }

    func testMovedOrRenamedVideoKeepsItsTranscriptWithoutReprocessing() async throws {
        let (_, library, data) = try makeTempPair()
        let originalURL = library.appendingPathComponent("old-name.mp4")
        try Data("identical-video-payload-for-rename".utf8).write(to: originalURL)

        let engine = MockTranscriptionEngine { _, _ in
            VideoTranscriptionOutput(
                text: "Happy birthday around the campfire",
                segments: [TranscriptSegment(start: 1.0, end: 3.0, text: "Happy birthday around the campfire")],
                language: "en_US"
            )
        }

        let first = try await VideoTranscriptionIndexer.runPass(
            videos: [VideoTranscriptionCandidate(relativePath: "old-name.mp4", fileURL: originalURL)],
            libraryRoot: library,
            dataRoot: data,
            engine: engine,
            throttleDelayMs: 0
        )
        XCTAssertEqual(first.transcribed, 1)
        XCTAssertEqual(engine.callCount, 1)

        // Move and rename the video into a nested folder.
        let nestedDir = library.appendingPathComponent("2026/camping", isDirectory: true)
        try FileManager.default.createDirectory(at: nestedDir, withIntermediateDirectories: true)
        let movedURL = nestedDir.appendingPathComponent("campfire-song.mp4")
        try FileManager.default.moveItem(at: originalURL, to: movedURL)

        let second = try await VideoTranscriptionIndexer.runPass(
            videos: [VideoTranscriptionCandidate(relativePath: "2026/camping/campfire-song.mp4", fileURL: movedURL)],
            libraryRoot: library,
            dataRoot: data,
            engine: engine,
            throttleDelayMs: 0
        )
        XCTAssertEqual(second.reusedByFingerprint, 1)
        XCTAssertEqual(second.transcribed, 0)
        XCTAssertEqual(engine.callCount, 1, "R3: moved/renamed video must reuse its transcript by fingerprint")
        XCTAssertEqual(second.summaries["2026/camping/campfire-song.mp4"]?.text, "Happy birthday around the campfire")
    }

    func testFailureRecordsBackoffAndRetriesAfterBackoffElapses() async throws {
        let (_, library, data) = try makeTempPair()
        let videoURL = library.appendingPathComponent("flaky.mp4")
        try Data("flaky-video-payload".utf8).write(to: videoURL)

        let engine = MockTranscriptionEngine { _, _ in
            throw MockEngineFailure.transient
        }

        let startNow: Int64 = 1_766_970_000_000
        let candidate = VideoTranscriptionCandidate(relativePath: "flaky.mp4", fileURL: videoURL)
        let failPass = try await VideoTranscriptionIndexer.runPass(
            videos: [candidate],
            libraryRoot: library,
            dataRoot: data,
            engine: engine,
            throttleDelayMs: 0,
            nowMs: { startNow }
        )
        XCTAssertEqual(failPass.failed, 1)
        XCTAssertEqual(engine.callCount, 1)

        // Immediate retry is skipped due to backoff.
        let backoffPass = try await VideoTranscriptionIndexer.runPass(
            videos: [candidate],
            libraryRoot: library,
            dataRoot: data,
            engine: engine,
            throttleDelayMs: 0,
            nowMs: { startNow + 10_000 }
        )
        XCTAssertEqual(backoffPass.skippedBackoff, 1)
        XCTAssertEqual(engine.callCount, 1)

        // Once backoff elapses, retry succeeds and produces a ready transcript.
        engine.setHandler { _, _ in
            VideoTranscriptionOutput(
                text: "Recovered after transient failure",
                segments: [TranscriptSegment(start: 0.0, end: 1.5, text: "Recovered after transient failure")],
                language: "en_US"
            )
        }
        let retryNow = startNow + VideoTranscriptionPolicy.retryDelayMs(attempts: 1) + 1_000
        let recoveredPass = try await VideoTranscriptionIndexer.runPass(
            videos: [candidate],
            libraryRoot: library,
            dataRoot: data,
            engine: engine,
            throttleDelayMs: 0,
            nowMs: { retryNow }
        )
        XCTAssertEqual(recoveredPass.transcribed, 1)
        XCTAssertEqual(engine.callCount, 2)
        XCTAssertEqual(recoveredPass.summaries["flaky.mp4"]?.text, "Recovered after transient failure")
    }

    func testCorruptedSidecarIsDetectedAndRebuilt() async throws {
        let (_, library, data) = try makeTempPair()
        let videoURL = library.appendingPathComponent("corrupt-check.mp4")
        try Data("corrupt-check-bytes".utf8).write(to: videoURL)

        let engine = MockTranscriptionEngine { _, call in
            VideoTranscriptionOutput(
                text: "Transcript attempt \(call)",
                segments: [TranscriptSegment(start: 0.0, end: 1.0, text: "Transcript attempt \(call)")],
                language: "en_US"
            )
        }

        let candidate = VideoTranscriptionCandidate(relativePath: "corrupt-check.mp4", fileURL: videoURL)
        _ = try await VideoTranscriptionIndexer.runPass(
            videos: [candidate],
            libraryRoot: library,
            dataRoot: data,
            engine: engine,
            throttleDelayMs: 0
        )
        XCTAssertEqual(engine.callCount, 1)

        // Corrupt the sidecar on disk (truncated/invalid JSON).
        let fp = try VideoTranscriptStore.streamingSHA256(of: videoURL)
        let sidecar = try VideoTranscriptStore.sidecarURL(dataRoot: data, libraryRoot: library, fingerprint: fp)
        try Data("{corrupted-json".utf8).write(to: sidecar)

        let rebuilt = try await VideoTranscriptionIndexer.runPass(
            videos: [candidate],
            libraryRoot: library,
            dataRoot: data,
            engine: engine,
            throttleDelayMs: 0
        )
        XCTAssertEqual(rebuilt.rebuiltCorrupted, 1)
        XCTAssertEqual(rebuilt.transcribed, 1)
        XCTAssertEqual(engine.callCount, 2)
        XCTAssertEqual(rebuilt.summaries["corrupt-check.mp4"]?.text, "Transcript attempt 2")
    }

    func testSilentVideoGetsNoSpeechMarkerAndIsNotRetriedForever() async throws {
        let (_, library, data) = try makeTempPair()
        let videoURL = library.appendingPathComponent("ocean-waves.mp4")
        try Data("silent-video-bytes".utf8).write(to: videoURL)

        let engine = MockTranscriptionEngine { _, _ in
            VideoTranscriptionOutput(text: "   ", segments: [], language: "en_US")
        }

        let candidate = VideoTranscriptionCandidate(relativePath: "ocean-waves.mp4", fileURL: videoURL)
        let first = try await VideoTranscriptionIndexer.runPass(
            videos: [candidate],
            libraryRoot: library,
            dataRoot: data,
            engine: engine,
            throttleDelayMs: 0
        )
        XCTAssertEqual(first.noSpeech, 1)
        XCTAssertTrue(first.summaries.isEmpty)
        XCTAssertEqual(engine.callCount, 1)

        let fp = try VideoTranscriptStore.streamingSHA256(of: videoURL)
        let loaded = try VideoTranscriptStore.loadSidecar(dataRoot: data, libraryRoot: library, fingerprint: fp)
        if case let .valid(record) = loaded {
            XCTAssertEqual(record.status, .noSpeech)
        } else {
            XCTFail("Expected valid no_speech sidecar")
        }

        // Second pass skips it without calling the engine again.
        let second = try await VideoTranscriptionIndexer.runPass(
            videos: [candidate],
            libraryRoot: library,
            dataRoot: data,
            engine: engine,
            throttleDelayMs: 0
        )
        XCTAssertEqual(second.skippedUnchanged, 1)
        XCTAssertEqual(engine.callCount, 1)
    }

    func testDataFolderInsideLibraryIsRefused() async throws {
        let (_, library, _) = try makeTempPair()
        let badData = library.appendingPathComponent("albumen-data", isDirectory: true)
        try FileManager.default.createDirectory(at: badData, withIntermediateDirectories: true)

        let engine = MockTranscriptionEngine { _, _ in
            VideoTranscriptionOutput(text: "hello", segments: [], language: "en_US")
        }

        do {
            _ = try await VideoTranscriptionIndexer.runPass(
                videos: [],
                libraryRoot: library,
                dataRoot: badData,
                engine: engine,
                throttleDelayMs: 0
            )
            XCTFail("Expected StoreError.dataFolderInsideLibrary")
        } catch VideoTranscriptStore.StoreError.dataFolderInsideLibrary {
            // Expected R2 enforcement.
        }
    }

    func testThrottlingAndPriorityPolicyDefaults() {
        XCTAssertEqual(VideoTranscriptionPolicy.defaultTaskPriority, .background)
        XCTAssertGreaterThan(VideoTranscriptionPolicy.defaultThrottleDelayMs, 0)
        XCTAssertTrue(VideoTranscriptionPolicy.isEnabled(environment: [:]))
        XCTAssertFalse(VideoTranscriptionPolicy.isEnabled(environment: ["ALBUMEN_TRANSCRIBE": "0"]))
        XCTAssertFalse(VideoTranscriptionPolicy.isEnabled(environment: ["ALBUMEN_TRANSCRIBE": "false"]))
        XCTAssertLessThan(
            VideoTranscriptionPolicy.retryDelayMs(attempts: 1),
            VideoTranscriptionPolicy.retryDelayMs(attempts: 2)
        )
    }

    func testUnavailableEngineDegradesQuietly() async throws {
        let (_, library, data) = try makeTempPair()
        let videoURL = library.appendingPathComponent("clip.mp4")
        try Data("some-video".utf8).write(to: videoURL)

        let engine = MockTranscriptionEngine(available: false) { _, _ in
            XCTFail("Engine must not be called when unavailable")
            return VideoTranscriptionOutput(text: "", segments: [], language: "en_US")
        }

        let report = try await VideoTranscriptionIndexer.runPass(
            videos: [VideoTranscriptionCandidate(relativePath: "clip.mp4", fileURL: videoURL)],
            libraryRoot: library,
            dataRoot: data,
            engine: engine,
            throttleDelayMs: 0
        )
        XCTAssertTrue(report.engineUnavailable)
        XCTAssertEqual(report.failed, 0)
        XCTAssertEqual(engine.callCount, 0)
    }

    func testRemoteTranscriptsRoundTripThroughOfflineSnapshot() throws {
        let (_, _, data) = try makeTempPair()
        let payload = """
        {"v":1,"items":[{"path":"2026/trip/kayak.mp4","fingerprint":"\(String(repeating: "a", count: 64))","text":"The orange kayak crossed the quiet river","segments":[{"start":0.3,"end":1.1,"text":"orange kayak"}],"language":"en_US"}]}
        """
        let snapshot = SavedLibrarySnapshot(
            savedAtMs: 1_766_970_000_000,
            libraryName: "Family Library",
            deviceID: "dev-1",
            hostID: "host-1",
            baseURL: "http://127.0.0.1:9000",
            catalog: #"""
            {"v":1,"count":1}
            {"path":"2026/trip/kayak.mp4","name":"kayak.mp4","day":"2026-05-01","kind":"video"}
            """#,
            events: "",
            albums: "",
            smartAlbums: "",
            places: "",
            people: "",
            annotations: "",
            transcripts: payload
        )
        try LibrarySnapshotStore.save(snapshot, directory: data)
        let prepared = try XCTUnwrap(PreparedSavedLibrary.load(directory: data))
        XCTAssertEqual(prepared.transcripts["2026/trip/kayak.mp4"]?.text, "The orange kayak crossed the quiet river")

        let query = LibrarySearch.Query(text: "orange kayak", favoritesOnly: false)
        let found = LibrarySearch.photos(prepared.catalog.photos, marks: [:], query: query, transcripts: prepared.transcripts)
        XCTAssertEqual(found.map(\.id), ["2026/trip/kayak.mp4"])
    }

    #if os(macOS)
    func testRealOnDeviceTranscriptionOfSyntheticSpokenVideoAndR2Isolation() async throws {
        let engine = AppleOnDeviceTranscriptionEngine()
        guard await engine.isAvailable() else {
            throw XCTSkip("On-device Speech assets are not installed on this host")
        }
        let ffmpegPath = ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg"]
            .first { FileManager.default.isExecutableFile(atPath: $0) }
        guard let ffmpegPath, FileManager.default.isExecutableFile(atPath: "/usr/bin/say") else {
            throw XCTSkip("say or ffmpeg not present for synthetic spoken video fixture")
        }

        let (root, library, data) = try makeTempPair()
        let aiffURL = root.appendingPathComponent("speech.aiff")
        let spokenVideoURL = library.appendingPathComponent("sunrise-kayak.mp4")
        let silentVideoURL = library.appendingPathComponent("silent-clip.mp4")

        try runProcess("/usr/bin/say", ["-o", aiffURL.path, "The orange kayak crossed the quiet river at sunrise."])
        try runProcess(ffmpegPath, [
            "-y", "-f", "lavfi", "-i", "color=c=blue:s=160x120:d=5",
            "-i", aiffURL.path, "-shortest",
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac",
            spokenVideoURL.path,
        ])
        try runProcess(ffmpegPath, [
            "-y", "-f", "lavfi", "-i", "color=c=black:s=160x120:d=2",
            "-an", "-c:v", "libx264", "-pix_fmt", "yuv420p",
            silentVideoURL.path,
        ])

        let beforeFiles = try listRelativeFiles(in: library)
        let report = try await VideoTranscriptionIndexer.runPass(
            videos: [
                VideoTranscriptionCandidate(relativePath: "sunrise-kayak.mp4", fileURL: spokenVideoURL),
                VideoTranscriptionCandidate(relativePath: "silent-clip.mp4", fileURL: silentVideoURL),
            ],
            libraryRoot: library,
            dataRoot: data,
            engine: engine,
            localeIdentifier: "en_US",
            throttleDelayMs: 0
        )

        // R2: zero files created inside the user's library folder.
        XCTAssertEqual(try listRelativeFiles(in: library), beforeFiles)
        XCTAssertEqual(report.transcribed, 1)
        XCTAssertEqual(report.noSpeech, 1)

        // Spoken phrase is findable via LibrarySearch.
        let photos = [
            LibraryPhoto(id: "sunrise-kayak.mp4", name: "sunrise-kayak.mp4", date: nil, day: "2026-05-01", fileURL: spokenVideoURL, assetLocalID: nil, kind: "video"),
            LibraryPhoto(id: "silent-clip.mp4", name: "silent-clip.mp4", date: nil, day: "2026-05-01", fileURL: silentVideoURL, assetLocalID: nil, kind: "video"),
        ]
        let query = LibrarySearch.Query(text: "orange kayak", favoritesOnly: false)
        let found = LibrarySearch.photos(photos, marks: [:], query: query, transcripts: report.summaries)
        XCTAssertEqual(found.map(\.id), ["sunrise-kayak.mp4"])
        let snippet = LibrarySearch.transcriptSnippet(for: "sunrise-kayak.mp4", query: query, transcripts: report.summaries)
        XCTAssertNotNil(snippet)
    }

    private func runProcess(_ executable: String, _ arguments: [String]) throws {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: executable)
        proc.arguments = arguments
        proc.standardOutput = FileHandle.nullDevice
        proc.standardError = FileHandle.nullDevice
        try proc.run()
        proc.waitUntilExit()
        XCTAssertEqual(proc.terminationStatus, 0, "\(executable) exited with \(proc.terminationStatus)")
    }
    #endif
}



final class VideoTranscriptionReviewTests: XCTestCase {
    @MainActor
    func testNewPassWaitsForCancelledPassToFinish() async throws {
        let queue = VideoTranscriptionQueue()
        let events = TranscriptionEvents()
        let first = queue.enqueue {
            await events.add("first started")
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 1_000_000)
            }
            await events.add("first saved")
        }
        await events.waitForFirst()
        let skipped = queue.enqueue { await events.add("skipped") }
        let last = queue.enqueue { await events.add("last") }
        await first.value
        await skipped.value
        await last.value
        let recorded = await events.values
        XCTAssertEqual(recorded, ["first started", "first saved", "last"])
    }

    func testLibraryIndexUsesTheSameLexicalPathAsTheServer() throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-transcript-key-\(UUID().uuidString)", isDirectory: true)
        let library = root.appendingPathComponent("library", isDirectory: true)
        let alias = root.appendingPathComponent("alias", isDirectory: true)
        let data = root.appendingPathComponent("data", isDirectory: true)
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createSymbolicLink(at: alias, withDestinationURL: library)
        let url = try VideoTranscriptStore.libraryIndexURL(dataRoot: data, libraryRoot: alias)
        XCTAssertEqual(url.lastPathComponent, LibraryIdentity.key(alias.path) + ".json")
    }
}

private actor TranscriptionEvents {
    var values: [String] = []
    func add(_ value: String) { values.append(value) }
    func waitForFirst() async {
        while values.isEmpty {
            try? await Task.sleep(nanoseconds: 1_000_000)
        }
    }
}

final class TranscriptSeekTests: XCTestCase {
    private func summary(_ segments: [TranscriptSegment], text: String? = nil) -> VideoTranscriptSummary {
        VideoTranscriptSummary(
            fingerprint: String(repeating: "a", count: 64),
            text: text ?? segments.map(\.text).joined(separator: " "),
            segments: segments,
            language: "en_US"
        )
    }

    func testHitUsesTheSegmentWhereThePhraseIsSpoken() {
        let s = summary([
            TranscriptSegment(start: 0.0, end: 2.5, text: "Welcome to the garden."),
            TranscriptSegment(start: 6.0, end: 9.0, text: "The orange kayak crossed the river."),
            TranscriptSegment(start: 9.5, end: 12.0, text: "Then we had lunch."),
        ])
        let snippet = LibrarySearch.transcriptSnippet(
            for: "talk.mp4",
            query: LibrarySearch.Query(text: "orange kayak", favoritesOnly: false),
            transcripts: ["talk.mp4": s]
        )
        XCTAssertEqual(snippet?.startSeconds, 6.0)
        let jump = TranscriptJump(photoID: "talk.mp4", segmentStart: snippet!.startSeconds, phrase: snippet!.text)
        XCTAssertEqual(jump.playbackStart, 5.0, accuracy: 0.001)
    }

    func testSegmentWithEveryTermWinsOverAnEarlierPartialMatch() {
        let segments = [
            TranscriptSegment(start: 1.0, end: 2.0, text: "An orange tree"),
            TranscriptSegment(start: 7.0, end: 9.0, text: "the orange kayak"),
        ]
        let match = LibrarySearch.matchedSegment(terms: ["orange", "kayak"], segments: segments)
        XCTAssertEqual(match?.start, 7.0)
        let partial = LibrarySearch.matchedSegment(terms: ["kayak", "sunset"], segments: segments)
        XCTAssertEqual(partial?.start, 7.0)
        XCTAssertNil(LibrarySearch.matchedSegment(terms: ["mountain"], segments: segments))
    }

    func testPlaybackStartNeverGoesBelowZero() {
        XCTAssertEqual(LibrarySearch.transcriptPlaybackStart(segmentStart: 0.4), 0)
        XCTAssertEqual(LibrarySearch.transcriptPlaybackStart(segmentStart: 0), 0)
        XCTAssertEqual(LibrarySearch.transcriptPlaybackStart(segmentStart: 12.25), 11.25, accuracy: 0.001)
        XCTAssertEqual(LibrarySearch.transcriptPlaybackStart(segmentStart: .nan), 0)
    }

    func testPlainTextTranscriptGetsOneSegmentFromTheStart() {
        let filled = VideoTranscriptStore.filledSegments(status: .ready, text: "Hello there", segments: [])
        XCTAssertEqual(filled, [TranscriptSegment(start: 0, end: 0, text: "Hello there")])
        XCTAssertEqual(VideoTranscriptStore.filledSegments(status: .noSpeech, text: "", segments: []), [])
        let timed = [TranscriptSegment(start: 3, end: 4, text: "kept")]
        XCTAssertEqual(VideoTranscriptStore.filledSegments(status: .ready, text: "kept", segments: timed), timed)

        let remote = """
        {"v":1,"items":[{"path":"a.mp4","fingerprint":"x","text":"Only plain text here","language":"en"}]}
        """
        let parsed = VideoTranscriptStore.parseRemoteResponse(Data(remote.utf8))
        XCTAssertEqual(parsed["a.mp4"]?.segments.first?.start, 0)
        XCTAssertEqual(parsed["a.mp4"]?.segments.count, 1)
    }

    func testStoredPlainTextTranscriptIsMigratedOnce() throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-migrate-\(UUID().uuidString)", isDirectory: true)
        let library = root.appendingPathComponent("library", isDirectory: true)
        let data = root.appendingPathComponent("data", isDirectory: true)
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let fp = String(repeating: "b", count: 64)
        var record = VideoTranscriptRecord(
            v: 1, fingerprint: fp, status: .ready, text: "Plain text only", segments: [],
            language: "en_US", engine: "legacy", engineVersion: "0", updatedAtMs: 1,
            attempts: 1, nextRetryAtMs: 0, lastError: nil, contentSha256: ""
        )
        record.contentSha256 = record.computeContentSha256()
        let url = try VideoTranscriptStore.sidecarURL(dataRoot: data, libraryRoot: library, fingerprint: fp)
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        // Write the legacy shape without a segments key at all.
        var object = try JSONSerialization.jsonObject(with: JSONEncoder().encode(record)) as! [String: Any]
        object.removeValue(forKey: "segments")
        try JSONSerialization.data(withJSONObject: object).write(to: url)

        XCTAssertEqual(try VideoTranscriptStore.migrateSegments(dataRoot: data, libraryRoot: library), 1)
        guard case let .valid(migrated) = try VideoTranscriptStore.loadSidecar(
            dataRoot: data, libraryRoot: library, fingerprint: fp
        ) else {
            return XCTFail("migrated sidecar should load as valid")
        }
        XCTAssertEqual(migrated.segments, [TranscriptSegment(start: 0, end: 0, text: "Plain text only")])
        let before = try Data(contentsOf: url)
        XCTAssertEqual(try VideoTranscriptStore.migrateSegments(dataRoot: data, libraryRoot: library), 0)
        XCTAssertEqual(try Data(contentsOf: url), before)
    }

    func testTranscriptionStatusLabelIsReadFromTheServerResponse() {
        let body = """
        {"v":1,"items":[],"transcription":{"state":"needs_engine","label":"Transcription: needs a speech engine"}}
        """
        XCTAssertEqual(
            VideoTranscriptStore.parseRemoteStatus(Data(body.utf8)),
            "Transcription: needs a speech engine"
        )
        XCTAssertEqual(VideoTranscriptStore.parseRemoteStatus(Data("{\"v\":1,\"items\":[]}".utf8)), "")
    }
}
