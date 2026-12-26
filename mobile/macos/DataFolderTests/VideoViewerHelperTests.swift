// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

final class VideoViewerHelperTests: XCTestCase {

    // MARK: - MediaPlayback.isVideo
    func testIsVideoWithSupportedExtensions() {
        XCTAssertTrue(MediaPlayback.isVideo(name: "movie.MOV"))
        XCTAssertTrue(MediaPlayback.isVideo(name: "clip.mp4"))
        XCTAssertTrue(MediaPlayback.isVideo(name: "video.M4V"))
    }

    func testIsVideoWithUnsupportedExtensions() {
        XCTAssertFalse(MediaPlayback.isVideo(name: "image.jpg"))
        XCTAssertFalse(MediaPlayback.isVideo(name: "audio.mp3"))
        XCTAssertFalse(MediaPlayback.isVideo(name: "document.pdf"))
    }

    // MARK: - MediaPlayback.wantsPlayer
    func testWantsPlayerWithKindVideo() {
        XCTAssertTrue(MediaPlayback.wantsPlayer(kind: "video", name: "anyfile.avi"))
        XCTAssertTrue(MediaPlayback.wantsPlayer(kind: "video", name: "Video"))
    }

    func testWantsPlayerWithIsVideo() {
        XCTAssertTrue(MediaPlayback.wantsPlayer(kind: "photo", name: "movie.mp4"))
        XCTAssertFalse(MediaPlayback.wantsPlayer(kind: "photo", name: "image.jpg"))
    }

    // MARK: - MediaPlayback.canPlay
    func testCanPlayWithSupportedExtensions() {
        XCTAssertTrue(MediaPlayback.canPlay(name: "movie.MOV"))
        XCTAssertTrue(MediaPlayback.canPlay(name: "clip.mp4"))
        XCTAssertTrue(MediaPlayback.canPlay(name: "video.M4V"))
    }

    func testCanPlayWithEmptyExtension() {
        XCTAssertTrue(MediaPlayback.canPlay(name: "Video"))
    }

    func testCanPlayWithUnsupportedExtensions() {
        XCTAssertFalse(MediaPlayback.canPlay(name: "movie.avi"))
        XCTAssertFalse(MediaPlayback.canPlay(name: "clip.mkv"))
        XCTAssertFalse(MediaPlayback.canPlay(name: "image.jpg"))
    }

    // MARK: - MediaPlayback.clock
    func testClockFormatting() {
        XCTAssertEqual(MediaPlayback.clock(0), "0:00")
        XCTAssertEqual(MediaPlayback.clock(7), "0:07")
        XCTAssertEqual(MediaPlayback.clock(723), "12:03")
        XCTAssertEqual(MediaPlayback.clock(3723), "1:02:03")
    }

    func testClockEdgeCases() {
        XCTAssertEqual(MediaPlayback.clock(-5), "0:00")
        XCTAssertEqual(MediaPlayback.clock(Double.nan), "0:00")
        XCTAssertEqual(MediaPlayback.clock(Double.infinity), "0:00")
    }

    // MARK: - MediaPlayback.fraction
    func testFractionNormal() {
        XCTAssertEqual(MediaPlayback.fraction(position: 30, duration: 100), 0.3)
    }

    func testFractionClamping() {
        XCTAssertEqual(MediaPlayback.fraction(position: -10, duration: 100), 0.0)
        XCTAssertEqual(MediaPlayback.fraction(position: 150, duration: 100), 1.0)
    }

    func testFractionEdgeCases() {
        XCTAssertEqual(MediaPlayback.fraction(position: 50, duration: 0), 0.0)
        XCTAssertEqual(MediaPlayback.fraction(position: 50, duration: Double.nan), 0.0)
    }

    // MARK: - MediaPlayback.seekTime
    func testSeekTimeNormal() {
        XCTAssertEqual(MediaPlayback.seekTime(fraction: 0.5, duration: 100), 50.0)
    }

    func testSeekTimeClamping() {
        XCTAssertEqual(MediaPlayback.seekTime(fraction: 1.2, duration: 100), 99.95)
        XCTAssertEqual(MediaPlayback.seekTime(fraction: -0.3, duration: 100), 0.0)
    }

    func testSeekTimeEdgeCases() {
        XCTAssertEqual(MediaPlayback.seekTime(fraction: 0.5, duration: 0), 0.0)
        XCTAssertEqual(MediaPlayback.seekTime(fraction: 0.5, duration: Double.nan), 0.0)
    }

    // MARK: - PageSwipe.step
    func testSwipeLeftLarge() {
        XCTAssertEqual(PageSwipe.step(dx: -120, dy: 0, allowsPaging: true), 1)
    }

    func testSwipeRightLarge() {
        XCTAssertEqual(PageSwipe.step(dx: 120, dy: 0, allowsPaging: true), -1)
    }

    func testSwipeShort() {
        XCTAssertEqual(PageSwipe.step(dx: -30, dy: 0, allowsPaging: true), 0)
    }

    func testSwipeMostlyVertical() {
        XCTAssertEqual(PageSwipe.step(dx: -70, dy: 100, allowsPaging: true), 0)
    }

    func testSwipeDisallowed() {
        XCTAssertEqual(PageSwipe.step(dx: -120, dy: 0, allowsPaging: false), 0)
    }

    // MARK: - VideoCopy strings
    func testVideoCopyStringsNonEmptyAndDistinct() {
        XCTAssertFalse(VideoCopy.macUnreachable.isEmpty)
        XCTAssertFalse(VideoCopy.phoneUnavailable.isEmpty)
        XCTAssertFalse(VideoCopy.unsupported.isEmpty)
        XCTAssertNotEqual(VideoCopy.macUnreachable, VideoCopy.phoneUnavailable)
        XCTAssertNotEqual(VideoCopy.macUnreachable, VideoCopy.unsupported)
        XCTAssertNotEqual(VideoCopy.phoneUnavailable, VideoCopy.unsupported)
    }

    // MARK: - MediaSource.phoneAsset equality
    func testMediaSourcePhoneAssetEquality() {
        let asset1 = MediaSource.phoneAsset(localID: "123")
        let asset2 = MediaSource.phoneAsset(localID: "123")
        let asset3 = MediaSource.phoneAsset(localID: "456")
        XCTAssertEqual(asset1, asset2)
        XCTAssertNotEqual(asset1, asset3)
    }
}

final class LivePhotoMovieTests: XCTestCase {
    private func photo(_ id: String, types: [String], local: String? = nil) -> LibraryPhoto {
        LibraryPhoto(
            id: id,
            name: (id as NSString).lastPathComponent,
            date: nil,
            day: "2026-12-25",
            fileURL: nil,
            assetLocalID: local,
            kind: MediaKind.kind(forName: id),
            mediaTypes: types
        )
    }

    func testLiveStillFindsCompanionMovieInSameFolder() {
        let still = photo("2026/2026-12-25/IMG_0001.JPG", types: ["live_photos"])
        let movie = photo("2026/2026-12-25/IMG_0001.MOV", types: [])
        let other = photo("2026/2026-12-24/IMG_0001.MOV", types: ["videos"])
        XCTAssertEqual(MediaPlayback.liveMoviePath(for: still, in: [still, other, movie]), movie.id)
    }

    func testPlainStillHasNoLiveMovie() {
        let still = photo("2026/2026-12-25/IMG_0002.JPG", types: [])
        let movie = photo("2026/2026-12-25/IMG_0002.MOV", types: [])
        XCTAssertNil(MediaPlayback.liveMoviePath(for: still, in: [still, movie]))
    }

    func testLiveStillFallsBackToMovieBesideItWhenCatalogOmitsCompanion() {
        let still = photo("day/IMG_0003.HEIC", types: ["live_photos"])
        XCTAssertEqual(MediaPlayback.liveMoviePath(for: still, in: [still]), "day/IMG_0003.MOV")
    }

    func testMovieItselfIsNotALiveStill() {
        let movie = photo("day/IMG_0004.MOV", types: ["live_photos"])
        XCTAssertNil(MediaPlayback.liveMoviePath(for: movie, in: [movie]))
    }
}
