// SPDX-License-Identifier: Apache-2.0

import XCTest
@testable import AlbumenFolder

final class NormieFlowTests: XCTestCase {
    func testSha256MatchesTheKnownVectors() {
        XCTAssertEqual(
            Sha256Hasher.hex(Data()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        )
        XCTAssertEqual(
            Sha256Hasher.hex(Data("abc".utf8)),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        )
    }

    func testLibraryKeyCleansThePath() {
        XCTAssertEqual(LibraryIdentity.canonical("/photos/./raid/../raid"), "/photos/raid")
        XCTAssertEqual(LibraryIdentity.canonical("/photos/raid/"), "/photos/raid")
        let key = LibraryIdentity.key("/photos/raid")
        XCTAssertEqual(key.count, 64)
        XCTAssertEqual(LibraryIdentity.key("/photos/./raid/../raid"), key)
        XCTAssertNotEqual(LibraryIdentity.key("/photos/other"), key)
    }

    func testAnnotationsPersistBesideTheDataFolder() throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-marks-\(UUID().uuidString)", isDirectory: true)
        let library = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-lib-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
        defer {
            try? FileManager.default.removeItem(at: root)
            try? FileManager.default.removeItem(at: library)
        }
        let photo = library.appendingPathComponent("2020/a.jpg")
        try FileManager.default.createDirectory(at: photo.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data("photo".utf8).write(to: photo)
        let before = try directorySnapshot(library)

        XCTAssertThrowsError(
            try AnnotationStore.update(
                dataRoot: root,
                libraryPath: library.path,
                relativePath: "../secret",
                favorite: true,
                rating: nil
            )
        ) { error in
            XCTAssertEqual(error as? AnnotationError, .path)
        }
        XCTAssertThrowsError(
            try AnnotationStore.update(
                dataRoot: root,
                libraryPath: library.path,
                relativePath: "2020/a.jpg",
                favorite: nil,
                rating: 6
            )
        ) { error in
            XCTAssertEqual(error as? AnnotationError, .rating)
        }
        XCTAssertThrowsError(
            try AnnotationStore.update(
                dataRoot: library,
                libraryPath: library.path,
                relativePath: "2020/a.jpg",
                favorite: true,
                rating: nil
            )
        ) { error in
            XCTAssertEqual(error as? AnnotationError, .insideLibrary)
        }

        let saved = try AnnotationStore.update(
            dataRoot: root,
            libraryPath: library.path,
            relativePath: "2020/a.jpg",
            favorite: true,
            rating: nil
        )
        XCTAssertTrue(saved.favorite)
        XCTAssertNil(saved.rating)
        let rated = try AnnotationStore.update(
            dataRoot: root,
            libraryPath: library.path,
            relativePath: "2020/a.jpg",
            favorite: nil,
            rating: 4
        )
        XCTAssertTrue(rated.favorite)
        XCTAssertEqual(rated.rating, 4)
        XCTAssertFalse(rated.updated.isEmpty)
        let loaded = AnnotationStore.load(dataRoot: root, libraryPath: library.path)
        XCTAssertEqual(loaded["2020/a.jpg"]?.favorite, true)
        XCTAssertEqual(loaded["2020/a.jpg"]?.rating, 4)
        let file = AnnotationStore.file(dataRoot: root, libraryPath: library.path)
        XCTAssertTrue(file.path.hasPrefix(root.path))
        XCTAssertFalse(file.path.hasPrefix(library.path))
        XCTAssertEqual(try directorySnapshot(library), before)

        let roundTrip = try JSONSerialization.data(withJSONObject: [
            "items": [
                "2020/a.jpg": ["favorite": true, "rating": 4, "updated": rated.updated],
            ],
        ])
        XCTAssertEqual(AnnotationDecoder.items(from: roundTrip)["2020/a.jpg"]?.rating, 4)
        let one = try JSONSerialization.data(withJSONObject: [
            "path": "2020/a.jpg", "favorite": true, "rating": 4, "updated": rated.updated,
        ])
        XCTAssertEqual(AnnotationDecoder.record(from: one)?.mark.favorite, true)
    }

    func testSidecarsAreReadWithoutWritingTheLibrary() throws {
        let library = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-side-\(UUID().uuidString)", isDirectory: true)
        let folder = library.appendingPathComponent("2020", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: library) }
        let photo = Data("not-a-real-photo".utf8)
        let albumen = Data(#"{"caption":"Dawn at the river","keywords":["trip","dawn"],"rating":4,"restored_date":"2020-05-20","gps":{"lat":37.5,"lon":-122.25}}"#.utf8)
        let xmp = Data("""
        <x:xmpmeta xmlns:x="adobe:ns:meta/">
         <rdf:Description>
          <dc:description><rdf:Alt><rdf:li>From xmp</rdf:li></rdf:Alt></dc:description>
          <dc:subject><rdf:Bag><rdf:li>river</rdf:li></rdf:Bag></dc:subject>
          <xmp:Rating>5</xmp:Rating>
         </rdf:Description>
        </x:xmpmeta>
        """.utf8)
        let aae = Data("<?xml version=\"1.0\"?><plist><string>adjustment</string></plist>".utf8)
        try photo.write(to: folder.appendingPathComponent("IMG_0001.jpg"))
        try albumen.write(to: folder.appendingPathComponent("IMG_0001.jpg.albumen.json"))
        try xmp.write(to: folder.appendingPathComponent("IMG_0001.xmp"))
        try aae.write(to: folder.appendingPathComponent("IMG_0001.AAE"))
        let before = try directorySnapshot(library)

        let report = try XCTUnwrap(SidecarReport.read(libraryRoot: library, relativePath: "2020/IMG_0001.jpg"))
        XCTAssertEqual(report.caption, "Dawn at the river")
        XCTAssertEqual(report.rating, 4)
        XCTAssertEqual(report.restoredDate, "2020-05-20")
        XCTAssertEqual(report.latitude ?? 0, 37.5, accuracy: 0.0001)
        XCTAssertEqual(report.longitude ?? 0, -122.25, accuracy: 0.0001)
        XCTAssertTrue(report.keywords.contains("trip"))
        XCTAssertTrue(report.keywords.contains("river"))
        XCTAssertEqual(report.sha256, Sha256Hasher.hex(photo))
        let kinds = report.sidecars.map(\.kind)
        XCTAssertTrue(kinds.contains("albumen_json"))
        XCTAssertTrue(kinds.contains("xmp"))
        XCTAssertTrue(kinds.contains("aae"))
        let albumenRow = try XCTUnwrap(report.sidecars.first { $0.kind == "albumen_json" })
        XCTAssertEqual(albumenRow.sha256, Sha256Hasher.hex(albumen))
        XCTAssertEqual(albumenRow.filename, "IMG_0001.jpg.albumen.json")
        XCTAssertTrue(albumenRow.preview.contains("Dawn at the river"))
        let aaeRow = try XCTUnwrap(report.sidecars.first { $0.kind == "aae" })
        XCTAssertEqual(aaeRow.sha256, Sha256Hasher.hex(aae))
        XCTAssertEqual(try directorySnapshot(library), before)
        XCTAssertNil(SidecarReport.read(libraryRoot: library, relativePath: "../secret"))
        XCTAssertNil(SidecarReport.read(libraryRoot: library, relativePath: "2020/../../secret"))
        XCTAssertEqual(try directorySnapshot(library), before)
    }

    func testSearchFiltersFavoritesDatesAndNamesOffTheCatalog() {
        let dawn = LibraryPhoto(
            id: "2020/Trip/dawn.jpg",
            name: "dawn.jpg",
            date: nil,
            day: "2020-03-02",
            fileURL: nil,
            assetLocalID: nil
        )
        let night = LibraryPhoto(
            id: "2019/night.jpg",
            name: "night.jpg",
            date: nil,
            day: "2019-11-01",
            fileURL: nil,
            assetLocalID: nil
        )
        let marks = [
            dawn.id: PhotoMark(favorite: true, rating: 4, updated: "2020-03-02T00:00:00Z"),
        ]
        let photos = [dawn, night]
        let favorites = LibrarySearch.photos(photos, marks: marks, query: LibrarySearch.Query(text: "", favoritesOnly: true))
        XCTAssertEqual(favorites.map(\.id), [dawn.id])
        let byWord = LibrarySearch.photos(photos, marks: marks, query: LibrarySearch.Query(text: "favorites", favoritesOnly: false))
        XCTAssertEqual(byWord.map(\.id), [dawn.id])
        let byYear = LibrarySearch.photos(photos, marks: marks, query: LibrarySearch.Query(text: "2019", favoritesOnly: false))
        XCTAssertEqual(byYear.map(\.id), [night.id])
        let byMonth = LibrarySearch.photos(photos, marks: marks, query: LibrarySearch.Query(text: "march", favoritesOnly: false))
        XCTAssertEqual(byMonth.map(\.id), [dawn.id])
        let byFolder = LibrarySearch.photos(photos, marks: marks, query: LibrarySearch.Query(text: "trip", favoritesOnly: false))
        XCTAssertEqual(byFolder.map(\.id), [dawn.id])
        let byStars = LibrarySearch.photos(photos, marks: marks, query: LibrarySearch.Query(text: "4 stars", favoritesOnly: false))
        XCTAssertEqual(byStars.map(\.id), [dawn.id])
        let events = [
            LibraryEvent(day: "2020-03-02", photos: [dawn]),
            LibraryEvent(day: "2019-11-01", photos: [night]),
        ]
        let kept = LibrarySearch.events(events, marks: marks, query: LibrarySearch.Query(text: "", favoritesOnly: true))
        XCTAssertEqual(kept.map(\.day), ["2020-03-02"])
    }

    func testRemotePlaybackCarriesTheBearer() throws {
        XCTAssertTrue(MediaPlayback.isVideo(name: "clip.MOV"))
        XCTAssertFalse(MediaPlayback.isVideo(name: "still.jpg"))
        XCTAssertEqual(MediaPlayback.httpHeaderFieldsKey, "AVURLAssetHTTPHeaderFieldsKey")
        XCTAssertEqual(
            MediaPlayback.assetHeaderFields(token: "device-token"),
            ["Authorization": "Bearer device-token"]
        )
        let media = try XCTUnwrap(
            RemoteLibraryRequest.media(base: "http://198.51.100.8:9", token: "device-token", path: "2020/clip.mov")
        )
        XCTAssertEqual(media.url?.absoluteString, "http://198.51.100.8:9/v1/media?path=2020%2Fclip.mov")
        XCTAssertEqual(media.value(forHTTPHeaderField: "Authorization"), "Bearer device-token")
        let sidecars = try XCTUnwrap(
            RemoteLibraryRequest.sidecars(base: "http://198.51.100.8:9/", token: "device-token", path: "2020/a.jpg")
        )
        XCTAssertEqual(sidecars.url?.path, "/v1/sidecars")
        XCTAssertEqual(sidecars.value(forHTTPHeaderField: "Authorization"), "Bearer device-token")
        let update = try XCTUnwrap(
            RemoteLibraryRequest.updateAnnotation(
                base: "http://198.51.100.8:9",
                token: "device-token",
                path: "2020/a.jpg",
                favorite: true,
                rating: 4
            )
        )
        XCTAssertEqual(update.httpMethod, "POST")
        let body = try XCTUnwrap(update.httpBody)
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: body) as? [String: Any])
        XCTAssertEqual(object["path"] as? String, "2020/a.jpg")
        XCTAssertEqual(object["favorite"] as? Bool, true)
        XCTAssertEqual(object["rating"] as? Int, 4)
    }

    func testPeopleAndPetsStayInSeparateAlbums() throws {
        let ada = FaceEmbedding(path: "a.jpg", kind: "person", species: nil, x: 0.1, y: 0.2, width: 0.3, height: 0.3, values: [1, 0, 0])
        let adaAgain = FaceEmbedding(path: "b.jpg", kind: "person", species: nil, x: 0.1, y: 0.2, width: 0.3, height: 0.3, values: [0.99, 0.01, 0])
        let dog = FaceEmbedding(path: "c.jpg", kind: "pet", species: "dog", x: 0, y: 0, width: 0.2, height: 0.2, values: [0, 1, 0])
        var clusters = VisionClusterer.assign([ada, dog, adaAgain], to: [])
        XCTAssertEqual(clusters.filter { $0.kind == "person" }.count, 1)
        XCTAssertEqual(clusters.filter { $0.kind == "pet" }.count, 1)
        let person = try XCTUnwrap(clusters.first { $0.kind == "person" })
        XCTAssertTrue(person.members.contains("a.jpg"))
        XCTAssertTrue(person.members.contains("b.jpg"))
        XCTAssertFalse(person.members.contains("c.jpg"))
        clusters = VisionClusterer.rename(clusters, id: person.id, name: "Ada")
        clusters = VisionClusterer.setHidden(clusters, id: person.id, hidden: true)
        XCTAssertTrue(clusters.first { $0.id == person.id }?.hidden == true)
        clusters = VisionClusterer.setHidden(clusters, id: person.id, hidden: false)
        let other = FaceEmbedding(path: "d.jpg", kind: "person", species: nil, x: 0, y: 0, width: 0.2, height: 0.2, values: [0, 0, 1])
        clusters = VisionClusterer.assign([other], to: clusters)
        let second = try XCTUnwrap(clusters.first { $0.kind == "person" && $0.id != person.id })
        let merged = try XCTUnwrap(VisionClusterer.merge(clusters, source: second.id, into: person.id))
        XCTAssertEqual(merged.filter { $0.kind == "person" }.count, 1)
        XCTAssertNil(VisionClusterer.merge(merged, source: merged.first { $0.kind == "pet" }!.id, into: person.id))
        let albums = VisionClusterer.albums(from: VisionClusterer.rename(merged, id: person.id, name: "Ada"))
        let photos = [
            LibraryPhoto(id: "a.jpg", name: "a.jpg", date: nil, day: "2020-01-01", fileURL: nil, assetLocalID: nil),
            LibraryPhoto(id: "z.jpg", name: "z.jpg", date: nil, day: "2020-01-01", fileURL: nil, assetLocalID: nil),
        ]
        let found = LibrarySearch.photos(photos, marks: [:], query: LibrarySearch.Query(text: "Ada", favoritesOnly: false), albums: albums)
        XCTAssertEqual(found.map(\.id), ["a.jpg"])
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("albumen-people-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let file = PeopleStore.File(processed: ["a.jpg"], clusters: merged)
        try PeopleStore.save(file, dataRoot: root, libraryPath: "/photos/library")
        let loaded = PeopleStore.load(dataRoot: root, libraryPath: "/photos/library")
        XCTAssertEqual(loaded.processed, ["a.jpg"])
        XCTAssertEqual(loaded.clusters.count, merged.count)
        XCTAssertTrue(PeopleStore.url(dataRoot: root, libraryPath: "/photos/library").path.hasPrefix(root.path))
    }

    func testCatalogKeepsGpsWhenTheLineHasIt() {
        let line = #"{"event":"photo","path":"2020/a.jpg","name":"a.jpg","day":"2020-05-20","latitude":37.5,"longitude":-122.25,"place_name":"Bay"}"#
        let fields = CatalogFields.parse(line)
        XCTAssertEqual(fields?.latitude ?? 0, 37.5, accuracy: 0.0001)
        XCTAssertEqual(fields?.longitude ?? 0, -122.25, accuracy: 0.0001)
        XCTAssertEqual(fields?.placeName, "Bay")
        let plain = #"{"event":"photo","path":"2020/b.jpg","name":"b.jpg","day":"2020-05-21"}"#
        XCTAssertNil(CatalogFields.parse(plain)?.latitude)
        var assembler = LibraryScanAssembler(root: URL(fileURLWithPath: "/library", isDirectory: true), cachedMode: true)
        _ = assembler.ingest(line: line, now: 0)
        guard case .finished(let snapshot, _) = assembler.ingest(line: #"{"event":"done","cached":true}"#, now: 1) else {
            return XCTFail("expected a snapshot")
        }
        XCTAssertEqual(snapshot.photos.first?.latitude ?? 0, 37.5, accuracy: 0.0001)
        XCTAssertEqual(snapshot.photos.first?.placeName, "Bay")
    }

    func testPlaceClustererKeepsAWideMapSmall() {
        var points: [GeoPoint] = []
        for index in 0..<50_000 {
            let lat = -60 + Double(index % 200) * 0.6
            let lon = -170 + Double(index % 340) * 1.0
            points.append(GeoPoint(id: "p\(index)", latitude: lat, longitude: lon))
        }
        let world = MapRegion(latitude: 0, longitude: 0, latitudeDelta: 160, longitudeDelta: 340)
        let started = Date()
        let clusters = PlaceClusterer.cluster(points, region: world)
        let elapsed = Date().timeIntervalSince(started)
        XCTAssertLessThan(clusters.count, 200, "world zoom made \(clusters.count) pins")
        XCTAssertEqual(clusters.reduce(0) { $0 + $1.count }, 50_000)
        XCTAssertTrue(clusters.allSatisfy { PlaceClusterer.shouldZoom($0, region: world) || $0.count == 1 })
        let tight = MapRegion(latitude: points[0].latitude, longitude: points[0].longitude, latitudeDelta: 0.05, longitudeDelta: 0.05)
        let near = PlaceClusterer.cluster(points, region: tight)
        XCTAssertLessThan(near.reduce(0) { $0 + $1.count }, 50_000)
        print(String(format: "clustered 50,000 places in %.3fs into %d pins", elapsed, clusters.count))
        XCTAssertLessThan(elapsed, 2, String(format: "clustered 50,000 places in %.3fs", elapsed))
    }

    func testDeviceRolesRoundTripAndGateTheLibrary() throws {
        XCTAssertEqual(DeviceRoles.macLibrary, DeviceRoles(archive: true, source: false, viewer: true))
        XCTAssertEqual(DeviceRoles.pairedPhone, DeviceRoles(archive: false, source: true, viewer: true))
        XCTAssertTrue(RoleGate.acceptsOriginals(host: .macLibrary, caller: .pairedPhone))
        XCTAssertFalse(
            RoleGate.acceptsOriginals(
                host: DeviceRoles(archive: false, source: false, viewer: true),
                caller: .pairedPhone
            )
        )
        XCTAssertFalse(RoleGate.canBrowse(DeviceRoles(archive: true, source: true, viewer: false)))
        XCTAssertEqual(
            RoleGate.backupStatus(
                source: .pairedPhone,
                archive: .macLibrary,
                archiveName: "Studio Mac",
                archiveDirectory: "/archives/photos",
                backedUp: false
            ),
            "Ready to send new photos & videos to Studio Mac"
        )
        XCTAssertEqual(
            RoleGate.backupStatus(
                source: .pairedPhone,
                archive: .macLibrary,
                archiveName: "Studio Mac",
                archiveDirectory: nil,
                backedUp: false
            ),
            "Choose an archive directory on Studio Mac to start backing up"
        )
        XCTAssertEqual(
            RoleGate.backupStatus(
                source: .pairedPhone,
                archive: .macLibrary,
                archiveName: "Studio Mac",
                archiveDirectory: "/archives/photos",
                backedUp: true
            ),
            "Backed up"
        )
        XCTAssertNil(
            RoleGate.backupStatus(
                source: DeviceRoles(archive: false, source: false, viewer: true),
                archive: .macLibrary,
                archiveName: "Studio Mac",
                archiveDirectory: "/archives/photos",
                backedUp: false
            )
        )
        let chosen = DeviceRoles(archive: true, source: true, viewer: false)
        let data = try JSONEncoder().encode(chosen)
        XCTAssertEqual(try JSONDecoder().decode(DeviceRoles.self, from: data), chosen)
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try DeviceRoleStore.save(chosen, directory: directory)
        XCTAssertEqual(DeviceRoleStore.load(directory: directory, fallback: .macLibrary), chosen)
        let listed = """
        {"device":{"device_id":"this","name":"Original Media","device_name":"Studio Mac","device_type":"mac","roles":{"archive":true,"source":false,"viewer":true},"archive_directory":"/archives/photos","viewer_library":"/libraries/photos"},"devices":[{"device_id":"phone","name":"iPhone","device_name":"Ada's iPhone","device_type":"iphone","roles":{"archive":false,"source":true,"viewer":true},"source_directory":"Photos library"}]}
        """.data(using: .utf8)!
        let parsed = try XCTUnwrap(DeviceDirectory.parse(listed))
        XCTAssertEqual(parsed.host.deviceName, "Studio Mac")
        XCTAssertEqual(parsed.host.deviceType, "mac")
        XCTAssertEqual(parsed.host.headline, "Studio Mac")
        XCTAssertEqual(DeviceCardText.title(name: "Studio Mac"), "Studio Mac")
        XCTAssertFalse(DeviceCardText.title(name: "Studio Mac").contains("·"))
        XCTAssertEqual(
            DeviceCardText.archiveDirectoryLabel(nil, library: "/Volumes/Original Media target dir"),
            "Not set"
        )
        XCTAssertEqual(
            DeviceCardText.archiveDirectoryLabel("", library: "/Volumes/Original Media target dir"),
            "Not set"
        )
        XCTAssertEqual(
            DeviceCardText.archiveDirectoryLabel(
                "/Volumes/Original Media target dir",
                library: "/Volumes/Original Media target dir"
            ),
            "/Volumes/Original Media target dir"
        )
        XCTAssertEqual(
            DeviceCardText.archiveDirectoryLabel("/archives/photos", library: "/Volumes/Original Media target dir"),
            "/archives/photos"
        )
        XCTAssertEqual(
            DeviceModelName.preferredName(reported: "iPhone", machine: "iPhone16,2"),
            "iPhone 15 Pro Max"
        )
        XCTAssertEqual(
            DeviceModelName.preferredName(reported: "iPhone", machine: "iPhone17,1"),
            "iPhone 16 Pro"
        )
        XCTAssertEqual(
            DeviceModelName.preferredName(reported: "Ada's iPhone", machine: "iPhone16,2"),
            "Ada's iPhone"
        )
        XCTAssertEqual(
            DeviceFingerprint.shortID("A1B2C3D4-E5F6-7890-ABCD-EF1234567890"),
            "ID a1b2c3d4"
        )
        let archive = "/Volumes/Original Media target dir"
        XCTAssertEqual(DirectoryChoice.normalize("  \(archive)  "), archive)
        let archiveHome = FileManager.default.temporaryDirectory
            .appendingPathComponent("albumen-archive-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: archiveHome, withIntermediateDirectories: true)
        let chosenArchive = DeviceProfile(
            id: "mac-1",
            deviceName: "Studio Mac",
            deviceType: "mac",
            roles: .macLibrary,
            archiveDirectory: DirectoryChoice.normalize(archive),
            sourceDirectory: nil,
            viewerLibrary: archive,
            isLocal: true
        )
        try DeviceRoleStore.saveProfile(chosenArchive, directory: archiveHome)
        let storedArchive = DeviceRoleStore.loadProfile(directory: archiveHome, fallback: .macLibrary)
        XCTAssertEqual(storedArchive.archiveDirectory, archive)
        XCTAssertEqual(
            DeviceCardText.archiveDirectoryLabel(storedArchive.archiveDirectory, library: archive),
            archive
        )
        let listedArchive = """
        {"device":{"device_id":"mac-1","device_name":"Studio Mac","device_type":"mac","roles":{"archive":true,"source":false,"viewer":true},"archive_directory":"\(archive)","viewer_library":"\(archive)"},"devices":[]}
        """.data(using: .utf8)!
        let roundTrip = try XCTUnwrap(DeviceDirectory.parse(listedArchive))
        XCTAssertEqual(roundTrip.host.archiveDirectory, archive)
        XCTAssertEqual(
            DeviceCardText.archiveDirectoryLabel(roundTrip.host.archiveDirectory, library: roundTrip.host.viewerLibrary),
            archive
        )
        try? FileManager.default.removeItem(at: archiveHome)
        XCTAssertEqual(parsed.host.roles, .macLibrary)
        XCTAssertEqual(parsed.host.archiveDirectory, "/archives/photos")
        XCTAssertNotEqual(parsed.host.deviceName, "Original Media")
        XCTAssertEqual(parsed.paired.first?.deviceName, "Ada's iPhone")
        XCTAssertEqual(parsed.paired.first?.deviceType, "iphone")
        XCTAssertEqual(parsed.paired.first?.sourceDirectory, "Photos library")
        let legacy = """
        {"device":{"device_id":"this","name":"Library","roles":{"archive":true,"source":false,"viewer":true}},"devices":[{"device_id":"phone","name":"iPhone","roles":{"archive":false,"source":true,"viewer":true}}]}
        """.data(using: .utf8)!
        let older = try XCTUnwrap(DeviceDirectory.parse(legacy))
        XCTAssertEqual(older.host.deviceName, "Library")
        XCTAssertEqual(older.host.deviceType, "mac")
        XCTAssertNil(older.host.archiveDirectory)
        XCTAssertEqual(older.paired.first?.deviceType, "iphone")
        let profile = DeviceProfile(
            id: "this",
            deviceName: "Studio Mac",
            deviceType: "mac",
            roles: chosen,
            archiveDirectory: "/archives/photos",
            sourceDirectory: nil,
            viewerLibrary: nil
        )
        try DeviceRoleStore.saveProfile(profile, directory: directory)
        let stored = DeviceRoleStore.loadProfile(directory: directory, fallback: .macLibrary)
        XCTAssertEqual(stored.deviceName, "Studio Mac")
        XCTAssertEqual(stored.deviceType, "mac")
        XCTAssertEqual(stored.archiveDirectory, "/archives/photos")
        XCTAssertEqual(stored.roles, chosen)
        try? FileManager.default.removeItem(at: directory)
    }

    func testHandleClusterSelectionZoomsAWidePinAndOpensATightOne() {
        let bay = [
            GeoPoint(id: "a", latitude: 37.7, longitude: -122.4),
            GeoPoint(id: "b", latitude: 37.8, longitude: -122.5),
        ]
        let pin = PlaceCluster(
            id: "bay",
            latitude: 37.75,
            longitude: -122.45,
            count: 2,
            photoIDs: ["a", "b"]
        )
        let wide = MapRegion(latitude: 20, longitude: 0, latitudeDelta: 80, longitudeDelta: 80)
        guard case let .zoom(closer) = PlaceSelection.handleClusterSelection(cluster: pin, region: wide, points: bay) else {
            return XCTFail("a wide pin zooms")
        }
        XCTAssertLessThan(closer.latitudeDelta, 1)
        XCTAssertEqual(closer.latitude, 37.75, accuracy: 0.001)
        let tight = MapRegion(latitude: 37.75, longitude: -122.45, latitudeDelta: 0.05, longitudeDelta: 0.05)
        XCTAssertEqual(
            PlaceSelection.handleClusterSelection(cluster: pin, region: tight, points: bay),
            .openGrid
        )
        let one = PlaceCluster(id: "one", latitude: 37.7, longitude: -122.4, count: 1, photoIDs: ["a"])
        XCTAssertEqual(
            PlaceSelection.handleClusterSelection(cluster: one, region: wide, points: bay),
            .openGrid
        )
        let spread = [
            GeoPoint(id: "n", latitude: 70, longitude: -100),
            GeoPoint(id: "s", latitude: -70, longitude: 100),
        ]
        let worldPin = PlaceCluster(id: "world", latitude: 0, longitude: 0, count: 2, photoIDs: ["n", "s"])
        let world = MapRegion(latitude: 0, longitude: 0, latitudeDelta: 160, longitudeDelta: 360)
        guard case let .zoom(step) = PlaceSelection.handleClusterSelection(cluster: worldPin, region: world, points: spread) else {
            return XCTFail("a world pin zooms")
        }
        XCTAssertEqual(step.latitudeDelta, 40, accuracy: 0.001)
    }

    func testCachedCatalogPublishesOneSnapshot() {
        let root = URL(fileURLWithPath: "/library", isDirectory: true)
        var assembler = LibraryScanAssembler(root: root, cachedMode: true)
        let started = Date()
        var partials = 0
        for index in 0..<50_000 {
            let name = String(format: "p%05d.jpg", index)
            let day = String(format: "%04d-%02d-%02d", 2010 + (index % 20), (index % 12) + 1, (index % 27) + 1)
            let line = "{\"event\":\"photo\",\"path\":\"\(day)/\(name)\",\"name\":\"\(name)\",\"day\":\"\(day)\"}"
            if let update = assembler.ingest(line: line, now: Double(index)) {
                if case .photos = update {
                    partials += 1
                }
            }
        }
        let done = assembler.ingest(
            line: "{\"event\":\"done\",\"cached\":true,\"count\":50000}",
            now: 50_000
        )
        let elapsed = Date().timeIntervalSince(started)
        XCTAssertEqual(partials, 0, "cached load published \(partials) partial snapshots")
        guard case .finished(let snapshot, let cached) = done else {
            return XCTFail("expected one finished snapshot")
        }
        XCTAssertTrue(cached)
        XCTAssertEqual(snapshot.photos.count, 50_000)
        XCTAssertEqual(snapshot.events.reduce(0) { $0 + $1.photos.count }, 50_000)
        var previous: LibraryPhoto?
        for photo in snapshot.photos {
            if let previous {
                XCTAssertFalse(LibraryCatalogOrder.isBefore(photo, previous))
            }
            previous = photo
        }
        let sample = snapshot.photos.first { $0.name == "p00000.jpg" }
        XCTAssertEqual(sample?.fileURL?.lastPathComponent, "p00000.jpg")
        XCTAssertTrue(sample?.fileURL?.path.contains("/library/") == true)
        print(String(format: "cached catalog of 50,000 lines took %.3fs", elapsed))
        XCTAssertLessThan(elapsed, 8, String(format: "cached catalog of 50,000 lines took %.3fs", elapsed))
    }

    private func directorySnapshot(_ root: URL) throws -> [String: Data] {
        guard let enumerator = FileManager.default.enumerator(
            at: root,
            includingPropertiesForKeys: [.isRegularFileKey],
            options: [.skipsHiddenFiles]
        ) else { return [:] }
        var files: [String: Data] = [:]
        for case let url as URL in enumerator {
            let values = try url.resourceValues(forKeys: [.isRegularFileKey])
            guard values.isRegularFile == true else { continue }
            let relative = url.path.replacingOccurrences(of: root.path, with: "")
            files[relative] = try Data(contentsOf: url)
        }
        return files
    }
}
