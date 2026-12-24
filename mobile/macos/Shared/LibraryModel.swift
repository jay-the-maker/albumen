// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import Foundation
#if os(macOS)
import Darwin
#endif

@MainActor
final class LibraryModel: ObservableObject {
    enum Section: String, Hashable {
        case events
        case photos
    }

    /// Sorted photos and day groups. Replaced as a whole snapshot.
    @Published private(set) var catalog = LibraryCatalogSnapshot.empty
    @Published var status = "Choose a folder of photos. Albumen only reads it."
    @Published var section: Section = .events
    @Published var openDay: String?
    @Published var viewer: LibraryPhoto?
    @Published var sourceLabel = ""
    @Published var busy = false
    @Published var macUnreachable = false
    @Published var macNeedsPairing = false
    @Published var viewingPaused = false
    @Published var searchText = ""
    @Published var favoritesOnly = false
    @Published private(set) var annotations: [String: PhotoMark] = [:]
    @Published private(set) var catalogRevision = 0
    @Published private(set) var marksRevision = 0
    @Published private(set) var geoPoints: [GeoPoint] = []
    @Published var placeIDs: Set<String>?
    @Published var showingPlaces = false
    @Published var placeFocus: GeoPoint?
    @Published private(set) var peopleClusters: [PeopleCluster] = []
    @Published private(set) var peopleStatus = ""
    @Published var peoplePaused = false
    @Published var showingPeople = false
    @Published var peopleFilter: PeopleFocus?
    @Published var rejectedMergePairs: Set<String> = []
    @Published private(set) var peopleRevision = 0
    private var peopleGeneration = 0
    let thumbs = ThumbnailStore()
    private var session = LibrarySession(libraryPath: "")
    private var remoteGeneration = 0
    private var pairedMac: PairedMac?
    var pairedDevice: PairedMac? { pairedMac }

    func isFavorite(_ photo: LibraryPhoto) -> Bool {
        annotations[photo.id]?.favorite == true
    }

    func rating(of photo: LibraryPhoto) -> Int {
        annotations[photo.id]?.rating ?? 0
    }

    func toggleFavorite(_ photo: LibraryPhoto) async {
        await writeMark(photo, favorite: !isFavorite(photo), rating: nil)
    }

    func setRating(_ photo: LibraryPhoto, _ stars: Int) async {
        let next = rating(of: photo) == stars ? 0 : stars
        await writeMark(photo, favorite: nil, rating: next)
    }

    func reloadMarks() async {
        #if os(macOS)
        if let path = libraryURL?.path {
            let loaded = await Task.detached { () -> [String: PhotoMark] in
                guard let root = try? AlbumenDataFolder.root() else { return [:] }
                return AnnotationStore.load(dataRoot: root, libraryPath: path)
            }.value
            replaceMarks(loaded)
            return
        }
        #endif
        guard let paired = pairedMac,
              let request = RemoteLibraryRequest.annotations(base: paired.baseURL, token: paired.token)
        else { return }
        guard let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200
        else { return }
        replaceMarks(AnnotationDecoder.items(from: data))
    }

    func sidecarReport(for photo: LibraryPhoto) async -> SidecarReport? {
        #if os(macOS)
        if let root = libraryURL, photo.fileURL != nil {
            let relative = photo.id
            return await Task.detached {
                SidecarReport.read(libraryRoot: root, relativePath: relative)
            }.value
        }
        #endif
        if let file = photo.fileURL {
            return await Task.detached {
                SidecarReport.readBeside(file)
            }.value
        }
        guard let paired = pairedMac,
              let request = RemoteLibraryRequest.sidecars(
                base: paired.baseURL,
                token: paired.token,
                path: photo.id
              ),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200
        else { return nil }
        return SidecarReport.decode(data)
    }

    private func replaceMarks(_ loaded: [String: PhotoMark]) {
        guard loaded != annotations else { return }
        annotations = loaded
        marksRevision += 1
    }

    private func storeCatalog(_ snapshot: LibraryCatalogSnapshot) {
        catalog = snapshot
        catalogRevision += 1
    }

    private func writeMark(_ photo: LibraryPhoto, favorite: Bool?, rating: Int?) async {
        if let paired = pairedMac, photo.fileURL == nil {
            guard let request = RemoteLibraryRequest.updateAnnotation(
                base: paired.baseURL,
                token: paired.token,
                path: photo.id,
                favorite: favorite,
                rating: rating
            ) else { return }
            guard let (data, response) = try? await URLSession.shared.data(for: request),
                  let http = response as? HTTPURLResponse, http.statusCode == 200,
                  let record = AnnotationDecoder.record(from: data)
            else {
                status = "Albumen could not save that mark in its data folder."
                return
            }
            annotations[record.path] = record.mark
            marksRevision += 1
            return
        }
        let libraryPath = markLibraryPath(for: photo)
        let relative = photo.id
        let saved: Result<PhotoMark, AnnotationError> = await Task.detached {
            guard let root = try? AlbumenDataFolder.root() else { return .failure(.unreadable) }
            do {
                let mark = try AnnotationStore.update(
                    dataRoot: root,
                    libraryPath: libraryPath,
                    relativePath: relative,
                    favorite: favorite,
                    rating: rating
                )
                return .success(mark)
            } catch let error as AnnotationError {
                return .failure(error)
            } catch {
                return .failure(.unreadable)
            }
        }.value
        switch saved {
        case let .success(mark):
            annotations[photo.id] = mark
            marksRevision += 1
        case .failure:
            status = "Albumen could not save that mark in its data folder."
        }
    }

    private func markLibraryPath(for photo: LibraryPhoto) -> String {
        #if os(macOS)
        if let libraryURL { return libraryURL.path }
        #endif
        if let file = photo.fileURL {
            return file.deletingLastPathComponent().path
        }
        return "camera-roll"
    }

    var photos: [LibraryPhoto] { catalog.photos }
    var events: [LibraryEvent] { catalog.events }

    func photos(on day: String) -> [LibraryPhoto] {
        catalog.photos(on: day)
    }

    var viewerList: [LibraryPhoto] {
        if let openDay {
            return photos(on: openDay)
        }
        return photos
    }

    /// Saves the folder before any scan. A failure is shown and logged.
    func remember(_ url: URL) -> Bool {
        do {
            try LibraryBookmark.save(url)
            sourceLabel = url.path
            return true
        } catch {
            status = error.localizedDescription
            sourceLabel = url.path
            #if os(macOS)
            ActivityLog.append(level: "error", message: "could not save the library folder")
            #endif
            return false
        }
    }

    func openFolder(_ url: URL) async {
        if url.path.isEmpty {
            status = "Choose a folder first."
            return
        }
        let switched = url.path != session.libraryPath
        if switched {
            session.switchLibrary(to: url.path)
            storeCatalog(.empty)
            annotations = [:]
            openDay = nil
            viewer = nil
        }
        pairedMac = nil
        _ = remember(url)
        sourceLabel = url.path
        remoteGeneration += 1
        thumbs.clearRemote()
        macUnreachable = false
        macNeedsPairing = false
        #if os(macOS)
        libraryURL = url
        if !switched {
            storeCatalog(.empty)
            openDay = nil
            viewer = nil
        }
        scanGeneration += 1
        let generation = scanGeneration
        HeldProcesses.stopScan()
        busy = true
        let listed = await readLines(
            url,
            arguments: McpArguments.catalog(library: url.path),
            refreshing: false,
            generation: generation
        )
        guard generation == scanGeneration else { return }
        LanHost.shared.start(library: url)
        if !LibraryLaunchPlan.choose(hasCatalog: listed == .cached).walksLibrary {
            busy = false
            return
        }
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue else {
            status = "The saved folder is not there. Choose it again."
            ActivityLog.append(level: "error", message: "saved library folder is missing")
            busy = false
            return
        }
        AgentHost.shared.start(library: url)
        guard generation == scanGeneration else { return }
        let resuming = listed == .resumable
        if resuming {
            status = "Showing the saved library. Catching up on new folders…"
        }
        _ = await readLines(
            url,
            arguments: McpArguments.scan(library: url.path),
            refreshing: resuming,
            generation: generation
        )
        if generation == scanGeneration {
            busy = false
        }
        #else
        await scanAll(url)
        #endif
    }

    #if os(macOS)
    /// Walk the current folder again and replace the saved catalog when the walk finishes.
    func rescan() async {
        guard let url = libraryURL else {
            status = "Choose a folder first."
            return
        }
        guard LibraryLaunchPlan.rescan().walksLibrary else { return }
        scanGeneration += 1
        let generation = scanGeneration
        HeldProcesses.stopScan()
        busy = true
        status = "Refreshing the library…"
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue else {
            status = "The saved folder is not there. Choose it again."
            ActivityLog.append(level: "error", message: "saved library folder is missing")
            busy = false
            return
        }
        _ = await readLines(
            url,
            arguments: McpArguments.scan(library: url.path),
            refreshing: !catalog.photos.isEmpty,
            generation: generation
        )
        if generation == scanGeneration {
            busy = false
        }
    }

    /// Start the local server for the folder on screen. A cached launch waits
    /// until this runs, so opening the grid does not stat the library.
    func attachAgents() {
        guard let url = libraryURL else { return }
        AgentHost.shared.start(library: url)
    }
    #endif

    func restoreFolder() async {
        guard let url = LibraryBookmark.restore() else { return }
        await openFolder(url)
    }

    private func scanAll(_ url: URL) async {
        busy = true
        status = "Reading photos…"
        let outcome = await Task.detached { () -> Result<LibraryCatalogSnapshot, Error> in
            Result {
                let items = try FolderLibrary.photos(in: url)
                return LibraryCatalogBuilder.snapshot(of: items)
            }
        }.value
        busy = false
        switch outcome {
        case let .failure(error):
            storeCatalog(.empty)
            status = error.localizedDescription
        case let .success(snapshot):
            storeCatalog(snapshot)
            let count = snapshot.photos.count
            let noun = count == 1 ? "photo" : "photos"
            status = count == 0 ? "No photos in this folder yet." : "\(count) \(noun). Read only."
            openDay = nil
            viewer = nil
        }
    }

    #if os(macOS)
    private var libraryURL: URL?
    private var scanGeneration = 0
    private var scanProcess: Process?

    private enum ImportEnd {
        case cached
        case resumable
        case scanned
        case absent
        case failed
        case cancelled
    }

    /// Read one `albumen-mcp` listing. JSON parsing and sorting happen on the
    /// pump’s background task. This actor only stores the snapshots.
    private func readLines(
        _ url: URL,
        arguments: [String],
        refreshing: Bool,
        generation: Int
    ) async -> ImportEnd {
        let failure = arguments.contains("--catalog") ? "catalog" : "scan"
        guard let launch = startMcp(arguments, failure: failure) else {
            return .failed
        }
        if arguments.contains("--catalog") {
            status = "Opening the saved catalog…"
        } else if !refreshing {
            status = "Reading photos…"
        }
        var end: ImportEnd = .failed
        let stream = LibraryScanPump.updates(
            from: launch.handle,
            library: url,
            cachedMode: arguments.contains("--catalog")
        )
        for await update in stream {
            if generation != scanGeneration || Task.isCancelled {
                end = .cancelled
                break
            }
            switch update {
            case .absent:
                end = .absent
            case .progress(let text):
                status = text
            case .photos(let snapshot):
                guard !refreshing else { continue }
                storeCatalog(snapshot)
                if !status.hasPrefix("Scanning") {
                    status = "Reading photos… · \(snapshot.photos.count)"
                }
            case .finished(let snapshot, let cached):
                showSnapshot(snapshot, refreshing: refreshing, cached: cached)
                end = cached ? .cached : .scanned
            case .resumable(let snapshot):
                showSnapshot(snapshot, refreshing: false, cached: true)
                end = .resumable
            case .incomplete(let snapshot):
                if !refreshing, !snapshot.photos.isEmpty {
                    storeCatalog(snapshot)
                }
                status = "The library scan stopped."
                ActivityLog.append(level: "error", message: "scan stopped")
                end = .failed
            }
        }
        finish(launch.process)
        return end
    }

    private func showSnapshot(_ snapshot: LibraryCatalogSnapshot, refreshing: Bool, cached: Bool) {
        let previousDay = openDay
        let previousViewer = viewer
        storeCatalog(snapshot)
        if refreshing {
            if let previousDay, snapshot.byDay[previousDay] != nil {
                openDay = previousDay
            } else {
                openDay = nil
            }
            if let previousViewer, snapshot.photos(on: previousViewer.day).contains(previousViewer) {
                viewer = previousViewer
            } else {
                viewer = nil
            }
        }
        let ids = snapshot.photos.map(\.id)
        if cached {
            session.showCached(ids)
        } else {
            session.showScanned(ids)
        }
        let count = snapshot.photos.count
        let noun = count == 1 ? "photo" : "photos"
        status = count == 0 ? "No photos in this folder yet." : "\(count) \(noun). Read only."
        reloadPlaces()
        reloadPeople()
        if showingPeople {
            beginPeopleIndex()
        }
    }

    private struct PlacesKey: Equatable {
        var catalogRevision: Int
        var stamp: GeoCacheStamp?
    }

    private var placesKey: PlacesKey?
    private var placesLoading = false

    func reloadPlaces() {
        Task {
            await self.loadPlaces(force: true)
        }
    }

    func loadPlaces(force: Bool) async {
        #if os(macOS)
        let root = try? AlbumenDataFolder.root()
        let path = libraryURL?.path
        let stamp: GeoCacheStamp? = await Task.detached(priority: .utility) {
            guard let root, let path else { return nil }
            return GeoCache.stamp(dataRoot: root, libraryPath: path)
        }.value
        guard libraryURL?.path == path else { return }
        let revision = catalogRevision
        let key = PlacesKey(catalogRevision: revision, stamp: stamp)
        if !force, key == placesKey {
            return
        }
        if placesLoading {
            return
        }
        placesLoading = true
        defer { placesLoading = false }
        let photos = catalog.photos
        let points = await Task.detached(priority: .utility) {
            let cache: [GeoPoint]
            if let root, let path {
                cache = GeoCache.points(dataRoot: root, libraryPath: path)
            } else {
                cache = []
            }
            return GeoCache.merge(catalog: photos, cache: cache)
        }.value
        if catalogRevision == revision, libraryURL?.path == path {
            placesKey = key
            geoPoints = points
        }
        #endif
    }

    func reloadPeople() {
        guard let root = try? AlbumenDataFolder.root(), let path = libraryURL?.path else { return }
        let loaded = PeopleStore.load(dataRoot: root, libraryPath: path)
        if loaded.clusters != peopleClusters {
            peopleClusters = loaded.clusters
            peopleRevision += 1
        }
        rejectedMergePairs = Set(loaded.rejectedPairs)
    }

    func beginPeopleIndex() {
        peopleGeneration += 1
        let generation = peopleGeneration
        let libraryPath = libraryURL?.path ?? ""
        let photos = catalog.photos.compactMap { photo -> (String, URL)? in
            guard let url = photo.fileURL else { return nil }
            return (photo.id, url)
        }
        Task(priority: .background) {
            await self.runPeopleIndex(photos, libraryPath: libraryPath, generation: generation)
        }
    }

    private func runPeopleIndex(_ photos: [(String, URL)], libraryPath: String, generation: Int) async {
        guard let root = try? AlbumenDataFolder.root() else { return }
        var file = PeopleStore.load(dataRoot: root, libraryPath: libraryPath)
        let done = Set(file.processed)
        let pending = photos.filter { !done.contains($0.0) }
        var index = 0
        while index < pending.count {
            if peopleGeneration != generation { return }
            while peoplePaused, peopleGeneration == generation {
                try? await Task.sleep(nanoseconds: 300_000_000)
            }
            if peopleGeneration != generation { return }
            let end = min(index + 2, pending.count)
            let batch = Array(pending[index..<end])
            index = end
            let faces = await withTaskGroup(of: [FaceEmbedding].self) { group in
                for item in batch {
                    group.addTask {
                        await Task.detached(priority: .background) {
                            PeoplePetsIndexer.detections(at: item.1, path: item.0)
                        }.value
                    }
                }
                var all: [FaceEmbedding] = []
                for await found in group {
                    all.append(contentsOf: found)
                }
                return all
            }
            file.clusters = VisionClusterer.assign(faces, to: file.clusters)
            file.processed.append(contentsOf: batch.map(\.0))
            peopleClusters = file.clusters
            peopleRevision += 1
            peopleStatus = "Indexed \(file.processed.count) photos"
            if file.processed.count % 50 < 2 {
                try? PeopleStore.save(file, dataRoot: root, libraryPath: libraryPath)
            }
        }
        try? PeopleStore.save(file, dataRoot: root, libraryPath: libraryPath)
        if peopleGeneration == generation {
            peopleStatus = file.clusters.isEmpty ? "No people or pets yet" : "People and pets are ready"
        }
    }

    private struct McpLaunch {
        let process: Process
        let handle: FileHandle
    }

    private func startMcp(_ arguments: [String], failure: String) -> McpLaunch? {
        guard let binary = Bundle.main.url(forAuxiliaryExecutable: "albumen-mcp"),
              FileManager.default.isExecutableFile(atPath: binary.path)
        else {
            status = "albumen-mcp is not inside this app. Rebuild with scripts/build-apple.sh."
            ActivityLog.append(level: "error", message: "\(failure) failed, bundled albumen-mcp is missing")
            busy = false
            return nil
        }
        guard let data = try? AlbumenDataFolder.root() else {
            status = "Albumen could not open its data folder."
            return nil
        }
        let proc = Process()
        proc.executableURL = binary
        proc.arguments = arguments
        var env = ProcessInfo.processInfo.environment
        // The same folder the app resolved, including an `ALBUMEN_HOME` override.
        env["ALBUMEN_HOME"] = data.path
        proc.environment = env
        let pipe = Pipe()
        let input = Pipe()
        proc.standardInput = input
        proc.standardOutput = pipe
        proc.standardError = FileHandle.nullDevice
        do {
            try proc.run()
        } catch {
            status = "The library \(failure) did not start. \(error.localizedDescription)"
            ActivityLog.append(level: "error", message: "\(failure) failed to start")
            busy = false
            return nil
        }
        scanProcess = proc
        HeldProcesses.trackScan(proc, input: input)
        return McpLaunch(process: proc, handle: pipe.fileHandleForReading)
    }

    private func finish(_ proc: Process) {
        if scanProcess === proc {
            scanProcess = nil
        }
        HeldProcesses.stopScanIfCurrent(proc)
    }

    #endif

    func show(place ids: Set<String>) {
        placeIDs = ids
        peopleFilter = nil
        showingPlaces = false
        section = .photos
        openDay = nil
    }

    func showPerson(_ cluster: PeopleCluster) {
        peopleFilter = PeopleFocus(cluster)
        placeIDs = nil
        showingPeople = false
        showingPlaces = false
        section = .photos
        openDay = nil
        favoritesOnly = false
    }

    func revealPeople() {
        peopleFilter = nil
        showingPeople = true
        showingPlaces = false
        #if os(macOS)
        beginPeopleIndex()
        #endif
    }

    func closePerson() {
        peopleFilter = nil
        showingPeople = true
        #if os(macOS)
        beginPeopleIndex()
        #endif
    }

    func faceThumb(for focus: PeopleFocus) async -> CGImage? {
        #if os(macOS)
        let libraryPath = libraryURL?.path ?? ""
        #else
        let libraryPath = pairedMac?.libraryName ?? ""
        #endif
        if let root = try? AlbumenDataFolder.root(), !libraryPath.isEmpty,
           let cached = FaceThumbStore.read(dataRoot: root, libraryPath: libraryPath, clusterID: focus.id) {
            return cached
        }
        let photo = catalog.photos.first { $0.id == focus.coverPath }
            ?? catalog.photos.first { focus.members.contains($0.id) }
        guard let photo else { return nil }
        await thumbs.loadThumb(photo)
        let source: CGImage?
        if let cached = thumbs.image(for: photo.id) {
            source = cached
        } else {
            source = await thumbs.fullImage(photo)
        }
        guard let source else { return nil }
        let box = FaceImageBox(source)
        let cropX = focus.cropX
        let cropY = focus.cropY
        let cropW = focus.cropW
        let cropH = focus.cropH
        let cropped = await Task.detached(priority: .utility) {
            FaceCrop.crop(box.image, x: cropX, y: cropY, width: cropW, height: cropH).map(FaceImageBox.init)
        }.value
        guard let cropped else { return source }
        if let root = try? AlbumenDataFolder.root(), !libraryPath.isEmpty {
            FaceThumbStore.write(cropped.image, dataRoot: root, libraryPath: libraryPath, clusterID: focus.id)
        }
        return cropped.image
    }

    func renamePerson(_ id: String, name: String) {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        peopleClusters = VisionClusterer.rename(peopleClusters, id: id, name: trimmed)
        if peopleFilter?.id == id {
            peopleFilter?.name = trimmed
        }
        rememberPeople(["action": "rename", "id": id, "name": trimmed])
    }

    func hidePerson(_ id: String, hidden: Bool) {
        peopleClusters = VisionClusterer.setHidden(peopleClusters, id: id, hidden: hidden)
        if hidden, peopleFilter?.id == id {
            closePerson()
        }
        rememberPeople(["action": "hide", "id": id, "hidden": hidden])
    }

    func favoritePerson(_ id: String, favorite: Bool) {
        peopleClusters = VisionClusterer.setFavorite(peopleClusters, id: id, favorite: favorite)
        if peopleFilter?.id == id {
            peopleFilter?.favorite = favorite
        }
        rememberPeople(["action": "favorite", "id": id, "favorite": favorite])
    }

    func setKeyPhoto(_ id: String, path: String) {
        peopleClusters = VisionClusterer.setKeyPhoto(peopleClusters, id: id, path: path)
        if let cluster = peopleClusters.first(where: { $0.id == id }), peopleFilter?.id == id {
            peopleFilter = PeopleFocus(cluster)
        }
        #if os(macOS)
        let libraryPath = libraryURL?.path ?? ""
        #else
        let libraryPath = pairedMac?.libraryName ?? ""
        #endif
        if let root = try? AlbumenDataFolder.root(), !libraryPath.isEmpty {
            FaceThumbStore.remove(dataRoot: root, libraryPath: libraryPath, clusterID: id)
        }
        rememberPeople(["action": "key_photo", "id": id, "path": path])
    }

    func removePhoto(_ path: String, from id: String) {
        peopleClusters = VisionClusterer.removeMember(peopleClusters, id: id, path: path)
        if let cluster = peopleClusters.first(where: { $0.id == id }) {
            if cluster.members.isEmpty {
                peopleClusters = VisionClusterer.setHidden(peopleClusters, id: id, hidden: true)
                if peopleFilter?.id == id {
                    closePerson()
                }
            } else if peopleFilter?.id == id {
                peopleFilter = PeopleFocus(cluster)
            }
        }
        rememberPeople(["action": "remove_member", "id": id, "path": path])
    }

    func mergePerson(_ source: String, into target: String) {
        guard let merged = VisionClusterer.merge(peopleClusters, source: source, into: target) else { return }
        peopleClusters = merged
        if peopleFilter?.id == source || peopleFilter?.id == target,
           let cluster = merged.first(where: { $0.id == target }) {
            peopleFilter = PeopleFocus(cluster)
        }
        rememberPeople(["action": "merge", "source": source, "into": target])
    }

    func dismissMerge(_ left: String, _ right: String) {
        rejectedMergePairs.insert(VisionClusterer.pairKey(left, right))
        rememberPeople(["action": "dismiss_merge", "source": left, "into": right])
    }

    private func rememberPeople(_ body: [String: Any]) {
        peopleRevision += 1
        #if os(macOS)
        guard let root = try? AlbumenDataFolder.root(), let path = libraryURL?.path else { return }
        var file = PeopleStore.load(dataRoot: root, libraryPath: path)
        file.clusters = peopleClusters
        file.rejectedPairs = rejectedMergePairs.sorted()
        try? PeopleStore.save(file, dataRoot: root, libraryPath: path)
        #else
        Task { await postPeople(body) }
        #endif
    }

    func clearPlaceFilter() {
        placeIDs = nil
    }

    func refreshPlaces() async {
        #if os(macOS)
        await loadPlaces(force: false)
        #else
        if let paired = pairedMac {
            await loadRemotePlaces(paired)
        }
        #endif
    }

    #if !os(macOS)
    private func postPeople(_ body: [String: Any]) async {
        guard let paired = pairedMac,
              let request = RemoteLibraryRequest.updatePeople(base: paired.baseURL, token: paired.token, body: body)
        else { return }
        _ = try? await URLSession.shared.data(for: request)
        await loadRemotePeople(paired)
    }
    #endif

    func loadRemotePeople(_ paired: PairedMac) async {
        guard let request = RemoteLibraryRequest.people(base: paired.baseURL, token: paired.token),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200
        else { return }
        let loaded = PeopleStore.decode(data)
        if loaded.clusters != peopleClusters {
            peopleClusters = loaded.clusters
            peopleRevision += 1
        }
        rejectedMergePairs = Set(loaded.rejectedPairs)
    }

    func loadRemotePlaces(_ paired: PairedMac) async {
        guard let request = RemoteLibraryRequest.places(base: paired.baseURL, token: paired.token),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200
        else { return }
        let points = GeoPoint.places(from: data)
        if points != geoPoints {
            geoPoints = points
        }
    }

    func connectMac(_ paired: PairedMac) async {
        remoteGeneration += 1
        let generation = remoteGeneration
        pairedMac = paired
        thumbs.useRemote(base: paired.baseURL, token: paired.token)
        sourceLabel = paired.libraryName
        macUnreachable = false
        macNeedsPairing = false
        busy = true
        status = "Opening \(paired.libraryName)…"
        session.switchLibrary(to: paired.baseURL)
        storeCatalog(.empty)
        annotations = [:]
        openDay = nil
        viewer = nil
        var lastSeen = -1
        while generation == remoteGeneration && !Task.isCancelled {
            let info = await Self.fetchLibrary(paired)
            guard generation == remoteGeneration else { return }
            switch info {
            case .unauthorized:
                busy = false
                macNeedsPairing = true
                macUnreachable = false
                status = "This iPhone is no longer paired. Scan the code on your Mac to connect again."
                return
            case .unreachable:
                markUnreachable()
                return
            case let .ready(library):
                let scanning = library.scanning
                if !scanning || library.seen != lastSeen || catalog.photos.isEmpty {
                    switch await Self.fetchCatalog(paired) {
                    case .unauthorized:
                        busy = false
                        macNeedsPairing = true
                        macUnreachable = false
                        status = "This iPhone is no longer paired. Scan the code on your Mac to connect again."
                        return
                    case .unreachable:
                        markUnreachable()
                        return
                    case .notViewer:
                        showViewerOff()
                        return
                    case let .ready(data):
                        let text = String(data: data, encoding: .utf8) ?? ""
                        let snapshot = await Task.detached(priority: .userInitiated) {
                            LibraryCatalogBuilder.snapshot(of: RemoteCatalog.photos(from: text))
                        }.value
                        guard generation == remoteGeneration else { return }
                        let previousDay = openDay
                        let previousViewer = viewer
                        storeCatalog(snapshot)
                        if let previousDay, snapshot.byDay[previousDay] != nil {
                            openDay = previousDay
                        } else {
                            openDay = nil
                        }
                        if let previousViewer, snapshot.photos.contains(previousViewer) {
                            viewer = previousViewer
                        } else {
                            viewer = nil
                        }
                        session.showCached(snapshot.photos.map(\.id))
                    }
                }
                guard generation == remoteGeneration else { return }
                let count = catalog.photos.count
                        viewingPaused = false
                        status = MacLibraryStatus.text(
                    libraryName: paired.libraryName,
                    photoCount: count,
                    scanning: scanning,
                    seen: library.seen
                )
                busy = scanning
                lastSeen = library.seen
                if !scanning {
                    await reloadMarks()
                    await loadRemotePlaces(paired)
                    await loadRemotePeople(paired)
                    return
                }
                try? await Task.sleep(nanoseconds: 3_000_000_000)
            }
        }
    }

    /// The device token when pairing succeeds, or a message the sheet can show.
    func exchangePairing(
        base: String,
        token: String,
        roles: DeviceRoles = .pairedPhone,
        deviceName: String? = nil
    ) async -> (paired: PairedMac?, message: String) {
        guard let request = RemoteLibraryRequest.pair(
            base: base,
            pairingToken: token,
            deviceName: deviceName ?? DeviceIdentity.machineName,
            roles: roles,
            deviceType: DeviceIdentity.machineType,
            clientID: ClientIdentity.id()
        ) else {
            return (nil, PairingFailureNote.message(statusCode: nil, networkDescription: nil))
        }
        do {
            let (data, response) = try await URLSession.shared.data(for: request)
            let statusCode = (response as? HTTPURLResponse)?.statusCode
            guard let statusCode else {
                return (nil, PairingFailureNote.message(statusCode: nil, networkDescription: nil))
            }
            if statusCode == 200, let paired = RemoteLibraryRequest.pairedMac(json: data, baseURL: base) {
                return (paired, "")
            }
            return (nil, PairingFailureNote.message(statusCode: statusCode, networkDescription: nil))
        } catch {
            return (nil, PairingFailureNote.message(statusCode: nil, networkDescription: error.localizedDescription))
        }
    }

    private enum RemoteBody {
        case ready(Data)
        case unauthorized
        case unreachable
        case notViewer
    }

    private enum RemoteInfo {
        case ready(RemoteLibraryInfo)
        case unauthorized
        case unreachable
    }

    private static func fetchLibrary(_ paired: PairedMac) async -> RemoteInfo {
        guard let request = RemoteLibraryRequest.library(base: paired.baseURL, token: paired.token) else {
            return .unreachable
        }
        switch await fetch(request) {
        case let .ready(data):
            if let info = RemoteLibraryInfo.parse(data) {
                return .ready(info)
            }
            return .unreachable
        case .unauthorized:
            return .unauthorized
        case .notViewer:
            return .unreachable
        case .unreachable:
            return .unreachable
        }
    }

    private static func fetchCatalog(_ paired: PairedMac) async -> RemoteBody {
        guard let request = RemoteLibraryRequest.catalog(base: paired.baseURL, token: paired.token) else {
            return .unreachable
        }
        return await fetch(request)
    }

    private static func fetch(_ request: URLRequest) async -> RemoteBody {
        do {
            let (data, response) = try await URLSession.shared.data(for: request)
            guard let http = response as? HTTPURLResponse else { return .unreachable }
            if http.statusCode == 401 { return .unauthorized }
            if http.statusCode == 403 { return .notViewer }
            guard (200..<300).contains(http.statusCode) else { return .unreachable }
            return .ready(data)
        } catch {
            return .unreachable
        }
    }

    func disconnectMac() {
        remoteGeneration += 1
        pairedMac = nil
        thumbs.clearRemote()
        storeCatalog(.empty)
        annotations = [:]
        sourceLabel = ""
        macUnreachable = false
        macNeedsPairing = false
        viewingPaused = false
        openDay = nil
        viewer = nil
        busy = false
        session = LibrarySession(libraryPath: "")
        status = "Choose a folder of photos. Albumen only reads it."
    }

    private func showViewerOff() {
        busy = false
        macUnreachable = false
        macNeedsPairing = false
        viewingPaused = true
        status = RoleGate.viewerOff
    }

    private func markUnreachable() {
        busy = false
        macUnreachable = true
        macNeedsPairing = false
        viewingPaused = false
        status = "Couldn't reach your Mac — make sure you're on the same Wi-Fi and Albumen is open on your Mac"
    }

    func show(assets: [LibraryPhoto], label: String) {
        remoteGeneration += 1
        pairedMac = nil
        thumbs.clearRemote()
        macUnreachable = false
        macNeedsPairing = false
        storeCatalog(LibraryCatalogBuilder.snapshot(of: assets))
        sourceLabel = label
        let count = catalog.photos.count
        let noun = count == 1 ? "photo" : "photos"
        status = count == 0 ? "No photos to show." : "\(count) \(noun). Read only."
        openDay = nil
        viewer = nil
    }
}

#if os(macOS)
struct HeldProcess {
    let process: Process
    let input: Pipe
}

enum ProcessStop {
    /// Close the child's stdin, ask it to exit, and wait. A child that is
    /// still running after a short wait is stopped so the scan lock is released.
    static func stop(_ held: HeldProcess) {
        try? held.input.fileHandleForWriting.close()
        let proc = held.process
        if proc.isRunning {
            proc.terminate()
            let deadline = Date().addingTimeInterval(2)
            while proc.isRunning, Date() < deadline {
                Thread.sleep(forTimeInterval: 0.05)
            }
            if proc.isRunning {
                kill(proc.processIdentifier, SIGKILL)
            }
        }
        if proc.processIdentifier > 0 {
            proc.waitUntilExit()
        }
    }
}

/// The MCP server and the scan child. Quit and the last window close stop both.
enum HeldProcesses {
    private static let gate = NSLock()
    private static var server: HeldProcess?
    private static var serverPidFile: String?
    private static var attachedPid: Int32 = 0
    private static var scan: HeldProcess?
    private static var lan: HeldProcess?

    static func trackServer(_ process: Process, input: Pipe, pidFile: String) {
        let previous = swapServer(HeldProcess(process: process, input: input), pidFile: pidFile)
        if let previous {
            ProcessStop.stop(previous)
        }
    }

    static func noteAttachedServer(pid: Int32, pidFile: String) {
        gate.lock()
        attachedPid = pid
        serverPidFile = pidFile
        gate.unlock()
    }

    static func trackScan(_ process: Process, input: Pipe) {
        let previous = swapScan(HeldProcess(process: process, input: input))
        if let previous {
            ProcessStop.stop(previous)
        }
    }

    static func stopScan() {
        if let held = swapScan(nil) {
            ProcessStop.stop(held)
        }
    }

    static func stopScanIfCurrent(_ process: Process) {
        gate.lock()
        let held: HeldProcess?
        if scan?.process === process {
            held = scan
            scan = nil
        } else {
            held = nil
        }
        gate.unlock()
        if let held {
            ProcessStop.stop(held)
        }
    }

    static func trackLan(_ process: Process, input: Pipe) {
        let previous = swapLan(HeldProcess(process: process, input: input))
        if let previous {
            ProcessStop.stop(previous)
        }
    }

    static func stopLan() {
        if let held = swapLan(nil) {
            ProcessStop.stop(held)
        }
    }

    static func lanIsRunning() -> Bool {
        gate.lock()
        let running = lan?.process.isRunning ?? false
        gate.unlock()
        return running
    }

    static func stopAll() {
        gate.lock()
        let heldServer = server
        server = nil
        let pidFile = serverPidFile
        serverPidFile = nil
        let pid = attachedPid
        attachedPid = 0
        let heldScan = scan
        scan = nil
        let heldLan = lan
        lan = nil
        gate.unlock()
        if let heldServer {
            ProcessStop.stop(heldServer)
        }
        stopPid(pid)
        if let pidFile {
            try? FileManager.default.removeItem(atPath: pidFile)
        }
        if let heldScan {
            ProcessStop.stop(heldScan)
        }
        if let heldLan {
            ProcessStop.stop(heldLan)
        }
    }

    private static func swapServer(_ next: HeldProcess?, pidFile: String?) -> HeldProcess? {
        gate.lock()
        let previous = server
        server = next
        if let pidFile {
            serverPidFile = pidFile
        } else if next == nil {
            serverPidFile = nil
        }
        if next != nil {
            attachedPid = 0
        }
        gate.unlock()
        return previous
    }

    private static func swapScan(_ next: HeldProcess?) -> HeldProcess? {
        gate.lock()
        let previous = scan
        scan = next
        gate.unlock()
        return previous
    }

    private static func swapLan(_ next: HeldProcess?) -> HeldProcess? {
        gate.lock()
        let previous = lan
        lan = next
        gate.unlock()
        return previous
    }

    private static func stopPid(_ pid: Int32) {
        guard pid > 1, pid != getpid() else { return }
        guard kill(pid, 0) == 0 else { return }
        kill(pid, SIGTERM)
        let deadline = Date().addingTimeInterval(2)
        while kill(pid, 0) == 0, Date() < deadline {
            Thread.sleep(forTimeInterval: 0.05)
        }
        if kill(pid, 0) == 0 {
            kill(pid, SIGKILL)
        }
    }
}
#endif
