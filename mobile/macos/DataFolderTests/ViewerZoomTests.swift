// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

final class ViewerZoomTests: XCTestCase {
    private let screen = CGSize(width: 390, height: 700)

    func testFittedPhotoAllowsPagingAndZoomedPhotoDoesNot() {
        XCTAssertTrue(ViewerZoom().allowsPaging)
        XCTAssertFalse(ViewerZoom().isZoomed)
        XCTAssertFalse(ViewerZoom(scale: 2).allowsPaging)
        XCTAssertTrue(ViewerZoom(scale: 2).isZoomed)
        XCTAssertTrue(ViewerZoom(scale: 1.005).allowsPaging)
    }

    func testPanoramaFitsAsAStripAndDoubleTapFillsTheHeight() {
        let image = CGSize(width: 12000, height: 2000)
        let fit = ViewerZoom.fitSize(image: image, in: screen)
        XCTAssertEqual(fit.width, 390, accuracy: 0.01)
        XCTAssertEqual(fit.height, 65, accuracy: 0.01)
        let maxScale = ViewerZoom.maxScale(imagePixels: image, fitSize: fit, screenScale: 3)
        let target = ViewerZoom.doubleTapScale(current: 1, fitSize: fit, viewSize: screen, maxScale: maxScale)
        XCTAssertEqual(target, 700 / 65, accuracy: 0.01)
        XCTAssertGreaterThanOrEqual(maxScale, target)
    }

    func testDoubleTapOnAPortraitPhotoZoomsInAndTheNextOneResets() {
        let image = CGSize(width: 3000, height: 4000)
        let fit = ViewerZoom.fitSize(image: image, in: screen)
        let maxScale = ViewerZoom.maxScale(imagePixels: image, fitSize: fit, screenScale: 3)
        let first = ViewerZoom.doubleTapScale(current: 1, fitSize: fit, viewSize: screen, maxScale: maxScale)
        XCTAssertEqual(first, ViewerZoom.readableFloor, accuracy: 0.01)
        let second = ViewerZoom.doubleTapScale(current: first, fitSize: fit, viewSize: screen, maxScale: maxScale)
        XCTAssertEqual(second, ViewerZoom.fitScale)
    }

    func testMaxScaleReachesTheOriginalPixelsAndIsBounded() {
        let image = CGSize(width: 8000, height: 6000)
        let fit = ViewerZoom.fitSize(image: image, in: screen)
        let maxScale = ViewerZoom.maxScale(imagePixels: image, fitSize: fit, screenScale: 3)
        XCTAssertEqual(maxScale, 8000 / 390 / 3 * 2, accuracy: 0.01)
        XCTAssertEqual(ViewerZoom.maxScale(imagePixels: CGSize(width: 100, height: 100), fitSize: CGSize(width: 390, height: 390), screenScale: 3), 4)
        XCTAssertEqual(ViewerZoom.maxScale(imagePixels: CGSize(width: 90000, height: 100), fitSize: CGSize(width: 390, height: 1), screenScale: 3), 40)
    }

    func testEmptySizesAreSafe() {
        XCTAssertEqual(ViewerZoom.fitSize(image: .zero, in: screen), .zero)
        XCTAssertEqual(
            ViewerZoom.doubleTapScale(current: 1, fitSize: .zero, viewSize: screen, maxScale: 8),
            ViewerZoom.readableFloor
        )
    }
}

