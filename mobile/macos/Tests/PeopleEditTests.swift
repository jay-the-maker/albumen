// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

final class PeopleEditTests: XCTestCase {
    func testSuggestionsRankTheClosestSameKindAndSkipDismissedPairs() {
        let ada = cluster("ada", kind: "person", centroid: [1, 0, 0])
        let adaAgain = cluster("again", kind: "person", centroid: [0.9, 0.1, 0])
        let stranger = cluster("stranger", kind: "person", centroid: [0, 0, 1])
        let dog = cluster("dog", kind: "pet", centroid: [0.9, 0.1, 0])
        var hidden = cluster("hidden", kind: "person", centroid: [0.95, 0.05, 0])
        hidden.hidden = true
        let ranked = VisionClusterer.mergeSuggestions(
            in: [ada, stranger, adaAgain, dog, hidden],
            rejected: []
        )
        XCTAssertEqual(ranked.first?.id, VisionClusterer.pairKey("ada", "again"))
        XCTAssertFalse(ranked.contains { $0.leftID == "dog" || $0.rightID == "dog" })
        XCTAssertFalse(ranked.contains { $0.leftID == "hidden" || $0.rightID == "hidden" })
        XCTAssertFalse(ranked.contains { $0.leftID == "stranger" || $0.rightID == "stranger" })
        let dismissed = VisionClusterer.mergeSuggestions(
            in: [ada, adaAgain],
            rejected: [VisionClusterer.pairKey("again", "ada")]
        )
        XCTAssertTrue(dismissed.isEmpty)
        XCTAssertLessThan(
            VisionClusterer.cosineDistance(ada.centroid, adaAgain.centroid),
            VisionClusterer.suggestDistance
        )
    }

    func testRenameFavoriteKeyPhotoRemovalAndDismissRoundTrip() throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-people-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let library = "/Volumes/Original Media target dir"
        var ada = cluster("ada", kind: "person", centroid: [1, 0])
        ada.members = ["one.jpg", "two.jpg"]
        ada.coverPath = "one.jpg"
        ada.cropX = 0.1
        ada.cropW = 0.2
        ada.cropH = 0.2
        let sam = cluster("sam", kind: "person", centroid: [0.8, 0.2])
        var file = PeopleStore.File(processed: ["one.jpg"], clusters: [ada, sam])
        try PeopleStore.save(file, dataRoot: directory, libraryPath: library)

        var loaded = PeopleStore.load(dataRoot: directory, libraryPath: library)
        loaded.clusters = VisionClusterer.rename(loaded.clusters, id: "ada", name: "Ada")
        loaded.clusters = VisionClusterer.setFavorite(loaded.clusters, id: "ada", favorite: true)
        loaded.clusters = VisionClusterer.setKeyPhoto(loaded.clusters, id: "ada", path: "two.jpg")
        loaded.clusters = VisionClusterer.removeMember(loaded.clusters, id: "ada", path: "one.jpg")
        guard let merged = VisionClusterer.merge(loaded.clusters, source: "sam", into: "ada") else {
            return XCTFail("expected a merge")
        }
        loaded.clusters = merged
        loaded.rejectedPairs = [VisionClusterer.pairKey("sam", "ada")]
        try PeopleStore.save(loaded, dataRoot: directory, libraryPath: library)

        let stored = PeopleStore.load(dataRoot: directory, libraryPath: library)
        let person = try XCTUnwrap(stored.clusters.first { $0.id == "ada" })
        XCTAssertEqual(person.name, "Ada")
        XCTAssertTrue(person.favorite)
        XCTAssertEqual(person.coverPath, "two.jpg")
        XCTAssertEqual(person.cropW, 0)
        XCTAssertFalse(person.members.contains("one.jpg"))
        XCTAssertTrue(person.members.contains("two.jpg"))
        XCTAssertTrue(person.members.contains("three.jpg") || person.members.contains(sam.members[0]))
        XCTAssertNil(stored.clusters.first { $0.id == "sam" })
        XCTAssertEqual(stored.rejectedPairs, [VisionClusterer.pairKey("ada", "sam")])
        let savedURL = PeopleStore.url(dataRoot: directory, libraryPath: library)
        XCTAssertFalse(savedURL.path.contains("Original Media"))
        XCTAssertTrue(savedURL.path.contains("/vision/"))
        XCTAssertTrue(savedURL.lastPathComponent == "people-pets.json")
        try? FileManager.default.removeItem(at: directory)
    }

    private func cluster(_ id: String, kind: String, centroid: [Double]) -> PeopleCluster {
        PeopleCluster(
            id: id,
            kind: kind,
            species: nil,
            name: "",
            hidden: false,
            coverPath: "\(id).jpg",
            cropX: 0.1,
            cropY: 0.2,
            cropW: 0.3,
            cropH: 0.3,
            members: ["\(id).jpg"],
            centroid: centroid
        )
    }
}
