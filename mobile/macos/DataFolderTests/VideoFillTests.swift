// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

/// On iPhone a movie in the viewer fills the whole screen, and the controls,
/// arrows, caption, and backup line float over it instead of squeezing it into
/// a small box (landscape showed a 16:9 movie at less than half the height).
/// LibraryViews.swift is not part of this package, so the layout contract is
/// read from the view source, and the fill and tap behaviour are tested directly.
final class VideoFillTests: XCTestCase {
    private func views() throws -> String {
        let here = URL(fileURLWithPath: #filePath)
        let file = here.deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Shared/LibraryViews.swift")
        return try String(contentsOf: file, encoding: .utf8)
    }

    /// The text of one declaration, from its header to the next declaration at the same level.
    private func block(_ text: String, from header: String, to end: String) throws -> String {
        let start = try XCTUnwrap(text.range(of: header), "missing \(header)")
        let rest = text[start.upperBound...]
        let stop = try XCTUnwrap(rest.range(of: end), "missing \(end) after \(header)")
        return String(rest[..<stop.lowerBound])
    }

    func testMoviePlayerFillsTheViewerEdgeToEdge() throws {
        let text = try views()
        let player = try block(text, from: "struct PhoneVideoView<", to: "private var controls: some View {")
        XCTAssertTrue(player.contains(".ignoresSafeArea()"), "the movie surface must extend under the status bar and home indicator")
        XCTAssertFalse(player.contains("VStack(spacing: 10)"), "the play bar must not sit in a stack under the movie")
        XCTAssertTrue(player.contains(".overlay(alignment: .bottom)"), "the play bar floats over the bottom of the movie")
        XCTAssertTrue(player.contains("ZStack {"), "the movie and its controls share one stack")
    }

    func testMovieSurfaceKeepsAspectWithoutCropping() throws {
        let text = try views()
        let surface = try block(text, from: "struct PlayerSurface: UIViewRepresentable {", to: "struct PhoneVideoView<")
        XCTAssertTrue(surface.contains("videoGravity = .resizeAspect"), "the whole frame is shown, undistorted and uncropped")
        XCTAssertFalse(surface.contains(".resizeAspectFill"))
    }

    func testViewerOverlaysChromeInsteadOfStackingItAroundTheMovie() throws {
        let text = try views()
        let immersive = try block(text, from: "private var immersiveBody: some View {", to: "private var pagingButtons: some View {")
        XCTAssertTrue(immersive.contains("viewerBody"))
        XCTAssertTrue(immersive.contains(".overlay(alignment: .top)"), "top bar floats over the movie")
        XCTAssertTrue(text.contains("bottomAccessory"), "caption and backup line float over the movie, in the player bottom stack")
        XCTAssertTrue(immersive.contains("pagingButtons"), "arrows float over the movie")
        XCTAssertTrue(immersive.contains("LinearGradient"), "a soft scrim keeps the overlaid controls readable")
        XCTAssertFalse(immersive.contains("Spacer()\n                viewerBody"), "the movie is not squeezed between spacers")
        XCTAssertFalse(immersive.contains(".padding(16)\n"), "no outer padding shrinks the movie")
        XCTAssertTrue(text.contains("if immersiveMovie {"), "iPhone movies use the full-screen layout")
    }

    func testPhotosKeepTheirExistingStackedViewer() throws {
        let text = try views()
        let stacked = try block(text, from: "private var stackedBody: some View {", to: "private var viewerCaption: some View {")
        XCTAssertTrue(stacked.contains("ZoomableImage") || stacked.contains("viewerBody"))
        XCTAssertTrue(stacked.contains("topControls"))
        XCTAssertTrue(stacked.contains("viewerCaption"))
    }

    func testTapOnTheMovieTogglesTheControls() throws {
        let text = try views()
        let player = try block(text, from: "struct PhoneVideoView<", to: "private var controls: some View {")
        XCTAssertTrue(player.contains(".onTapGesture { onToggleChrome() }"), "a tap on the movie shows or hides the controls")
        // The center play symbol may start playback; the movie surface itself toggles the controls.
        XCTAssertTrue(player.contains(".contentShape(Rectangle())\n            .onTapGesture { onToggleChrome() }"), "the movie surface tap toggles the controls")
        XCTAssertEqual(player.components(separatedBy: ".onTapGesture { controller.togglePlay() }").count - 1, 1, "only the center play symbol starts playback on tap")
        XCTAssertTrue(player.contains("controller.togglePlay()"), "play and pause stay available from the play button and the play bar")
        XCTAssertTrue(text.contains("onToggleChrome: { chrome.toggle() }"))

        var chrome = ViewerChrome()
        XCTAssertTrue(chrome.visible, "controls start shown")
        chrome.toggle()
        XCTAssertFalse(chrome.visible, "first tap hides the controls")
        chrome.toggle()
        XCTAssertTrue(chrome.visible, "second tap brings them back")
        chrome.toggle()
        chrome.show()
        XCTAssertTrue(chrome.visible, "opening another item shows the controls")
    }

    func testSixteenByNineMovieFillsLandscapeHeightAndPortraitWidth() {
        let movie = CGSize(width: 1920, height: 1080)
        // Landscape phone, full screen in points.
        let landscape = CGSize(width: 932, height: 430)
        let wide = ViewerFill.aspectFit(media: movie, in: landscape)
        XCTAssertEqual(wide.height, 430, accuracy: 0.01, "landscape: the movie fills the full height")
        XCTAssertEqual(wide.width, 430 * 16 / 9, accuracy: 0.01)
        XCTAssertTrue(ViewerFill.fillsOneAxis(media: movie, in: landscape))

        // Portrait phone.
        let portrait = CGSize(width: 430, height: 932)
        let tall = ViewerFill.aspectFit(media: movie, in: portrait)
        XCTAssertEqual(tall.width, 430, accuracy: 0.01, "portrait: the movie fills the full width")
        XCTAssertEqual(tall.height, 430 * 9 / 16, accuracy: 0.01)
        XCTAssertTrue(ViewerFill.fillsOneAxis(media: movie, in: portrait))

        // A vertical 9:16 movie in portrait also fills the width: the phone is
        // taller than 9:16, so the bars are above and below.
        let vertical = ViewerFill.aspectFit(media: CGSize(width: 1080, height: 1920), in: portrait)
        XCTAssertEqual(vertical.width, 430, accuracy: 0.01)
        XCTAssertTrue(ViewerFill.fillsOneAxis(media: CGSize(width: 1080, height: 1920), in: portrait))

        // A very tall screen recording fills the height instead.
        let tallClip = CGSize(width: 1080, height: 2340)
        XCTAssertEqual(ViewerFill.aspectFit(media: tallClip, in: landscape).height, 430, accuracy: 0.01)

        XCTAssertEqual(ViewerFill.aspectFit(media: .zero, in: landscape), .zero)
    }

    func testTheOldStackedLayoutDidNotFillTheScreen() {
        // Jay's landscape screenshot: the movie was about 346 x 195 points on a 932 x 430 screen.
        let movie = CGSize(width: 1920, height: 1080)
        let squeezed = CGSize(width: 932, height: 195)
        let fit = ViewerFill.aspectFit(media: movie, in: squeezed)
        XCTAssertLessThan(fit.height, 430 * 0.5, "the stacked layout left the movie under half the screen height")
    }

    func testCaptionAndPlayBarShareOneBottomStack() throws {
        let text = try views()
        XCTAssertFalse(text.contains("controlsClearance"), "no fixed gap guesses the height of the play bar")

        // The viewer no longer floats the caption on its own over the movie.
        let immersive = try block(text, from: "private var immersiveBody: some View {", to: "private var pagingButtons: some View {")
        XCTAssertFalse(immersive.contains(".overlay(alignment: .bottom)"), "the caption is not a separate bottom overlay")
        XCTAssertFalse(immersive.contains("viewerCaption"), "the caption is handed to the movie player instead")

        // Both movie call sites (a video, and a Live Photo movie) pass the caption in.
        XCTAssertEqual(text.components(separatedBy: "            immersiveCaption\n        }").count - 1
            + text.components(separatedBy: "                immersiveCaption\n            }").count - 1, 2,
            "the video and the Live Photo movie both draw the caption in the player's bottom stack")

        // The player lays the caption out above its play bar or failure message.
        let player = try block(text, from: "struct PhoneVideoView<", to: "private var controls: some View {")
        let stackStart = try XCTUnwrap(player.range(of: "VStack(spacing: 6) {\n                    bottomAccessory"))
        let stack = String(player[stackStart.lowerBound...])
        let caption = try XCTUnwrap(stack.range(of: "bottomAccessory"))
        let failure = try XCTUnwrap(stack.range(of: "if let failure = controller.failure"))
        let failureText = try XCTUnwrap(stack.range(of: "Text(failure)"))
        let bar = try XCTUnwrap(stack.range(of: "controls\n"))
        XCTAssertTrue(caption.lowerBound < failure.lowerBound, "the caption comes before the failure message in the stack")
        XCTAssertTrue(caption.lowerBound < failureText.lowerBound)
        XCTAssertTrue(failureText.lowerBound < bar.lowerBound, "the play bar is the last item, under the caption")
        XCTAssertTrue(stack.contains(".fixedSize(horizontal: false, vertical: true)"), "a wrapped failure message keeps its full height")
        XCTAssertEqual(player.components(separatedBy: ".overlay(alignment: .bottom)").count - 1, 1, "one bottom overlay holds the whole stack")
    }

    func testBottomScrimGrowsWithTheBottomStack() throws {
        let text = try views()
        let player = try block(text, from: "struct PhoneVideoView<", to: "private var controls: some View {")
        XCTAssertTrue(player.contains(".background(alignment: .bottom) {"), "the bottom scrim is the background of the bottom stack")
        XCTAssertTrue(player.contains("LinearGradient"), "a soft scrim keeps the caption and controls readable")
        let immersive = try block(text, from: "private var immersiveBody: some View {", to: "private var pagingButtons: some View {")
        XCTAssertFalse(immersive.contains(".frame(height: 190)"), "no fixed-height bottom scrim that a tall stack can outgrow")
        XCTAssertTrue(immersive.contains(".frame(height: 110)"), "the top scrim stays behind the top bar")
    }
}
