// SPDX-License-Identifier: Apache-2.0

// Transcribes the videos in a synthetic library once with the Mac's built-in
// on-device speech engine and stores the transcripts in the given data folder.
// Used by scripts/check-transcript-seek.py. Never reads real photos or videos.
//
//   transcript-fixture <library folder> <data folder>

import Foundation

@main
struct TranscriptFixture {
    static func main() async {
        let args = CommandLine.arguments
        guard args.count == 3 else {
            FileHandle.standardError.write(Data("usage: transcript-fixture <library> <data>\n".utf8))
            exit(2)
        }
        let library = URL(fileURLWithPath: args[1], isDirectory: true)
        let data = URL(fileURLWithPath: args[2], isDirectory: true)
        #if os(macOS)
        let engine = AppleOnDeviceTranscriptionEngine()
        guard await engine.isAvailable() else {
            print("engine unavailable")
            exit(3)
        }
        let names = (try? FileManager.default.contentsOfDirectory(atPath: library.path)) ?? []
        let videos = names.sorted().filter { MediaPlayback.isVideo(name: $0) }.map {
            VideoTranscriptionCandidate(relativePath: $0, fileURL: library.appendingPathComponent($0))
        }
        do {
            let report = try await VideoTranscriptionIndexer.runPass(
                videos: videos,
                libraryRoot: library,
                dataRoot: data,
                engine: engine,
                localeIdentifier: "en_US",
                throttleDelayMs: 0
            )
            print("transcribed=\(report.transcribed) noSpeech=\(report.noSpeech) failed=\(report.failed)")
            for (path, summary) in report.summaries.sorted(by: { $0.key < $1.key }) {
                print("\(path): \(summary.text)")
                for seg in summary.segments {
                    print(String(format: "  %.2f-%.2f %@", seg.start, seg.end, seg.text))
                }
            }
        } catch {
            print("transcription failed: \(error)")
            exit(4)
        }
        #else
        exit(5)
        #endif
    }
}
