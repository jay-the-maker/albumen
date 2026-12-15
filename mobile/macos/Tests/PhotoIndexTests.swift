// SPDX-License-Identifier: Apache-2.0

import XCTest

@testable import AlbumenFolder

final class PhotoIndexTests: XCTestCase {
    private func photo(_ id: String) -> LibraryPhoto {
        LibraryPhoto(id: id, name: id, date: nil, day: "2020-01-01", fileURL: nil, assetLocalID: nil)
    }

    func testFindsCoverThenFirstMemberInTheLibrary() {
        let photos = (0..<50).map { photo("p\($0).jpg") }
        let index = PhotoIndex(photos: photos, revision: 3)
        XCTAssertEqual(index.revision, 3)
        XCTAssertEqual(index.photo(cover: "p7.jpg", members: ["p1.jpg"])?.id, "p7.jpg")
        XCTAssertEqual(index.photo(cover: "gone.jpg", members: ["missing.jpg", "p9.jpg", "p2.jpg"])?.id, "p9.jpg")
        XCTAssertNil(index.photo(cover: "gone.jpg", members: ["missing.jpg"]))
        XCTAssertEqual(index.position(of: "p49.jpg"), 49)
    }

    func testDuplicateIdsKeepTheFirstPhoto() {
        let index = PhotoIndex(photos: [photo("a.jpg"), photo("b.jpg"), photo("a.jpg")], revision: 0)
        XCTAssertEqual(index.position(of: "a.jpg"), 0)
    }

    /// Every People avatar used to scan the whole library on the main thread.
    /// Looking up many covers through the index must stay quick on a large library.
    func testManyCoverLookupsStayFastOnALargeLibrary() {
        let count = 300_000
        let photos = (0..<count).map { photo("2020/2020-01-01/IMG_\($0).JPG") }
        let started = Date()
        let index = PhotoIndex(photos: photos, revision: 1)
        var found = 0
        for step in 0..<500 {
            let cover = "2020/2020-01-01/IMG_\((step * 599) % count).JPG"
            if index.photo(cover: cover, members: []) != nil { found += 1 }
        }
        let elapsed = Date().timeIntervalSince(started)
        XCTAssertEqual(found, 500)
        XCTAssertLessThan(elapsed, 2.0, "index build plus 500 lookups took \(elapsed) s")
    }
}
