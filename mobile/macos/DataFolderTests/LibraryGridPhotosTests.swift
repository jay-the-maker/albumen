// SPDX-License-Identifier: Apache-2.0

import XCTest

@testable import AlbumenFolder

final class LibraryGridPhotosTests: XCTestCase {
    private let all: [LibraryPhoto] = {
        func photo(_ id: String, video: Bool = false) -> LibraryPhoto {
            var p = LibraryPhoto(id: id, name: id + ".jpg", date: nil, day: "2024-01-01", fileURL: nil, assetLocalID: nil)
            p.mediaTypes = video ? ["videos"] : ["photos"]
            return p
        }
        return [photo("a", video: true), photo("b", video: true), photo("c"), photo("d", video: true)]
    }()

    private var marks: [String: PhotoMark] {
        [
            "a": PhotoMark(favorite: true, rating: nil, flagged: true, updated: ""),
            "c": PhotoMark(favorite: true, rating: nil, flagged: false, updated: ""),
            "d": PhotoMark(favorite: false, rating: nil, flagged: true, updated: ""),
        ]
    }

    /// The full library grid, with its search, collection and media lists
    /// computed ahead of time as the library screen does.
    private func fullGrid(_ request: SlideshowIndexRequest) -> [LibraryPhoto] {
        let marks = self.marks
        let photos = request.openDay.map { day in all.filter { $0.day == day } } ?? all
        let shown = request.query.isActive || request.collection.isActive
            ? LibraryGridPhotos.filtered(photos, query: request.query, collection: request.collection, marks: marks, albums: [], transcripts: [:])
            : []
        func base() -> [LibraryPhoto] {
            LibraryGridPhotos.base(
                searchActive: request.query.isActive,
                searched: { shown },
                openDay: request.openDay,
                onDay: { day in all.filter { $0.day == day } },
                all: { all }
            )
        }
        let shownMedia = request.mediaSlug.map { MediaKind.filter(base(), slug: $0) } ?? []
        return LibraryGridPhotos.choose(
            backup: { request.backupFilter == nil ? nil : request.backupPhotos },
            base: { base() },
            people: request.people,
            places: request.places,
            mediaSlug: request.mediaSlug,
            media: { _, _ in shownMedia },
            collectionActive: request.collection.isActive,
            collection: { shown }
        )
    }

    private func assertSame(
        _ request: SlideshowIndexRequest,
        _ expected: Set<String>,
        file: StaticString = #filePath,
        line: UInt = #line
    ) {
        var index = SlideshowIndex(catalog: LibraryCatalogBuilder.snapshot(of: all))
        index.marks = marks
        let full = SlideshowSource.choose(
            view: fullGrid(request),
            selectedPhotoIDs: request.selectedPhotoIDs,
            eventsView: false,
            events: [],
            selectedEventIDs: [],
            openEvent: request.openDay != nil,
            albumOpen: request.albumID != nil || request.smartAlbumID != nil
        ).photos.map(\.id)
        let summary = index.choose(request).photos.map(\.id)
        XCTAssertEqual(Set(full), expected, file: file, line: line)
        XCTAssertEqual(summary, full, file: file, line: line)
    }

    func testPersonAlbumPlaceFlaggedAndMediaSmartAlbumMatchInSummaryAndFullLibrary() {
        var person = SlideshowIndexRequest()
        person.albumID = "album"
        person.collection = CollectionQuery(flaggedOnly: false, albumFilter: true, albumMembers: ["a"], smartFilter: false, smartIDs: [])
        person.people = ["a", "b", "c"]
        assertSame(person, ["a", "b", "c"])

        var place = SlideshowIndexRequest()
        place.collection = CollectionQuery(flaggedOnly: true, albumFilter: false, albumMembers: [], smartFilter: false, smartIDs: [])
        place.places = ["b", "c", "d"]
        assertSame(place, ["b", "c", "d"])

        var media = SlideshowIndexRequest()
        media.smartAlbumID = "smart"
        media.collection = CollectionQuery(flaggedOnly: false, albumFilter: false, albumMembers: [], smartFilter: true, smartIDs: ["a"])
        media.mediaSlug = "videos"
        assertSame(media, ["a", "b", "d"])

        // With no person, place or media filter, the collection still applies.
        var albumOnly = person
        albumOnly.people = nil
        assertSame(albumOnly, ["a"])

        // An active search already includes the collection on both paths.
        person.query = LibrarySearch.Query(text: "", favoritesOnly: true)
        assertSame(person, ["a"])

        // Person wins over place, and place wins over media.
        var combined = media
        combined.places = ["c", "d"]
        assertSame(combined, ["c", "d"])
        combined.people = ["b", "c"]
        assertSame(combined, ["b", "c"])

        combined.backupFilter = .onlyOnPhone
        combined.backupPhotos = [all[3]]
        // The summary backup filter for non-Mac photos uses the captured list.
        var index = SlideshowIndex(catalog: LibraryCatalogBuilder.snapshot(of: all))
        index.marks = marks
        XCTAssertEqual(index.choose(combined).photos.map(\.id), ["d"])
        XCTAssertEqual(fullGrid(combined).map(\.id), ["d"])
    }
}
