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
    /// The Mac's library alone. The grid reads catalog, which adds this iPhone's own photos.
    private(set) var macBase = LibraryCatalogSnapshot.empty
    private var phonePhotos: [LibraryPhoto] = []
    let backup = BackupBoard()
    /// The Mac's own fingerprint progress, read from the data folder. Empty on a phone.
    let fingerprints = FingerprintWatch()
    @Published var backupFilter: BackupStatus?
    var requestPhoneAccess: (() -> Void)?
    var onMacShown: (() -> Void)?
    var onMacOnline: (() -> Void)?
    private var backupCache: (key: String, photos: [LibraryPhoto])?
    @Published var status = "Choose a folder of photos. Albumen only reads it."
    @Published var section: Section = .events
    @Published var openDay: String?
    @Published var viewer: LibraryPhoto?
    /// Set when a search hit that matched spoken words opens a video: the
    /// viewer starts playback just before the matched segment and shows the
    /// matched phrase briefly. Cleared when the viewer moves to another item.
    @Published var transcriptJump: TranscriptJump? = nil
    /// Status line from the library computer, such as
    /// "Transcription: needs a speech engine". Empty when unknown.
    @Published private(set) var transcriptionStatusLabel: String = ""
    @Published var sourceLabel = ""
    @Published var busy = false
    @Published var macUnreachable = false
    @Published var macNeedsPairing = false
    @Published var connectionPill = ""
    @Published var showConnectionDetail = false
    @Published var linkState: LibraryPresence = .starting
    @Published private(set) var lastConnectionRequest: ConnectionRequestResult = .pending
    /// Summary: every day with its cover and count. Full: every photo.
    @Published private(set) var detail: LibraryDetail = .full
    /// True from launch until a library, saved or from the Mac, has been read or has failed.
    @Published private(set) var loadPending = false
    @Published private(set) var savedPhotoCount: Int?
    @Published private(set) var summaryMediaCounts: [String: Int] = [:]
    @Published private(set) var summaryMediaMixed = false
    @Published var savedPreviewBytes = 0
    @Published var cachedOriginals: Set<String> = []
    @Published var viewingPaused = false
    @Published var searchText = ""
    @Published var favoritesOnly = false
    @Published var flaggedOnly = false
    @Published var albumID: String?
    @Published var smartAlbumID: String?
    @Published private(set) var annotations: [String: PhotoMark] = [:]
    @Published private(set) var eventDocument = EventDocument.empty
    @Published private(set) var arrangedEvents: [LibraryEvent] = []
    @Published private(set) var albumBook = AlbumBook.empty {
        didSet { collectionRevision += 1 }
    }
    @Published private(set) var smartBook = SmartBook.empty
    @Published private(set) var smartMatches: [String] = []
    @Published private(set) var collectionRevision = 0
    @Published private(set) var catalogRevision = 0
    @Published private(set) var marksRevision = 0
    @Published private(set) var transcripts: [String: VideoTranscriptSummary] = [:]
    @Published private(set) var transcriptsRevision = 0
    private var transcriptionGeneration = 0
    private var transcriptionTask: Task<Void, Never>?
    private var transcriptReloadGeneration = 0
    @Published private(set) var geoPoints: [GeoPoint] = []
    @Published var placeIDs: Set<String>?
    @Published var showingPlaces = false
    @Published var placeFocus: GeoPoint?
    @Published private(set) var peopleClusters: [PeopleCluster] = []
    /// Face images supplied for an offscreen snapshot. Empty in the app.
    var snapshotFaces: [String: CGImage] = [:]

    /// Supplies People data for an offscreen snapshot. Not used by the app.
    func applyPeopleSnapshot(_ clusters: [PeopleCluster], faces: [String: CGImage]) {
        peopleClusters = clusters
        snapshotFaces = faces
        peopleStatus = ""
    }
    @Published private(set) var peopleStatus = ""
    @Published var peoplePaused = false
    @Published var showingPeople = false
    @Published var peopleFilter: PeopleFocus?
    @Published var rejectedMergePairs: Set<String> = []
    @Published private(set) var peopleRevision = 0
    private var peopleGeneration = 0
    /// Where each photo sits in the catalog, built off the main thread.
    private var photoIndex: PhotoIndex?
    let thumbs = ThumbnailStore()
    /// Place pins for the map. They are made off the main thread, and on a
    /// phone by the Mac, so the map never holds every located photo.
    let placePins = PlacePins()
    @Published private(set) var peopleMembersLoading = false
    @Published private(set) var peopleMessage = ""
    private var session = LibrarySession(libraryPath: "")
    private var remoteGeneration = 0
    private var remoteSeen = -1
    private var latestCatalog = ""
    private var reach = ReconnectMachine()
    private var wakeRequested = false
    private(set) var browsingPhonePhotos = false
    private var pairedMac: PairedMac?
    var pairedDevice: PairedMac? { pairedMac }
    /// The library computer's display name, as Devices & Roles shows it.
    var libraryHostName: String? { LibraryHostName.paired() }

    var savedPreviewLabel: String { ByteCountText.line(savedPreviewBytes) }

    /// This device's own copy of the previews, places and people. Every browse
    /// screen on a phone reads it; the Mac only fills it in the background.
    let previewSync = PreviewSync()
    private var savedReloadTask: Task<Void, Never>?

    func startPreviewSync() {
        #if !os(macOS)
        guard let paired = pairedMac else { return }
        previewSync.onSaved = { [weak self] in self?.previewSaved() }
        previewSync.start(PreviewSync.Identity(
            base: paired.baseURL,
            token: paired.token,
            libraryName: paired.libraryName,
            hostID: paired.hostID
        ))
        #endif
    }

    private func previewSaved() {
        guard savedReloadTask == nil else { return }
        savedReloadTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 800_000_000)
            await self?.thumbs.reloadWaiting()
            self?.savedReloadTask = nil
        }
    }

    func previewOnly(_ photo: LibraryPhoto) -> Bool {
        guard photo.fileURL == nil, photo.assetLocalID == nil else { return false }
        guard linkState == .showingCache || linkState == .connecting else { return false }
        return !cachedOriginals.contains(photo.id)
    }

    func bootReach(paired: Bool, hasCache: Bool) {
        lastConnectionRequest = .pending
        reach.hostName = libraryHostName
        applyReach(reach.launch(paired: paired, hasCache: hasCache))
    }

    func wakeReach() {
        wakeRequested = true
        reach.hostName = libraryHostName
        applyReach(reach.wake())
    }

    func consumeWake() -> Bool {
        let value = wakeRequested
        wakeRequested = false
        return value
    }

    var reachDelay: Double { reach.delaySeconds }

    func isFavorite(_ photo: LibraryPhoto) -> Bool {
        annotations[photo.id]?.favorite == true
    }

    func rating(of photo: LibraryPhoto) -> Int {
        annotations[photo.id]?.rating ?? 0
    }

    func isFlagged(_ photo: LibraryPhoto) -> Bool {
        annotations[photo.id]?.flagged == true
    }

    func toggleFavorite(_ photo: LibraryPhoto) async {
        await writeMark(photo, favorite: !isFavorite(photo), rating: nil, flagged: nil)
    }

    func setRating(_ photo: LibraryPhoto, _ stars: Int) async {
        let next = rating(of: photo) == stars ? 0 : stars
        await writeMark(photo, favorite: nil, rating: next, flagged: nil)
    }

    func toggleFlag(_ photo: LibraryPhoto) async {
        await writeMark(photo, favorite: nil, rating: nil, flagged: !isFlagged(photo))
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
        reapplyQueuedAnnotations()
    }

    func setTranscriptionStatus(_ label: String) {
        if transcriptionStatusLabel != label {
            transcriptionStatusLabel = label
        }
    }

    private func replaceTranscripts(_ loaded: [String: VideoTranscriptSummary]) {
        guard loaded != transcripts else { return }
        transcripts = loaded
        transcriptsRevision += 1
    }

    func reloadTranscripts() async {
        transcriptReloadGeneration += 1
        let reload = transcriptReloadGeneration
        let remote = remoteGeneration
        let generation = transcriptionGeneration
        #if os(macOS)
        if libraryURL != nil {
            setTranscriptionStatus(
                VideoTranscriptionPolicy.isEnabled() ? "Transcription: on" : "Transcription: off"
            )
        }
        if let rootURL = libraryURL {
            let loaded = await Task.detached(priority: .utility) { () -> [String: VideoTranscriptSummary] in
                guard let dataRoot = try? AlbumenDataFolder.root(),
                      let index = try? VideoTranscriptStore.loadLibraryIndex(dataRoot: dataRoot, libraryRoot: rootURL)
                else { return [:] }
                return VideoTranscriptStore.summaries(from: index)
            }.value
            guard reload == transcriptReloadGeneration, remote == remoteGeneration,
                  generation == transcriptionGeneration, libraryURL?.path == rootURL.path,
                  !Task.isCancelled
            else { return }
            replaceTranscripts(loaded)
            return
        }
        #endif
        guard let paired = pairedMac,
              let request = RemoteLibraryRequest.transcripts(base: paired.baseURL, token: paired.token)
        else { return }
        guard let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200
        else { return }
        #if os(macOS)
        guard libraryURL == nil else { return }
        #endif
        guard reload == transcriptReloadGeneration, remote == remoteGeneration,
              generation == transcriptionGeneration, pairedMac == paired,
              !Task.isCancelled
        else { return }
        replaceTranscripts(VideoTranscriptStore.parseRemoteResponse(data))
        setTranscriptionStatus(VideoTranscriptStore.parseRemoteStatus(data))
    }

    func beginVideoTranscription() {
        #if os(macOS)
        guard let rootURL = libraryURL else { return }
        transcriptionGeneration += 1
        let generation = transcriptionGeneration
        let remote = remoteGeneration
        let enabled = VideoTranscriptionPolicy.isEnabled()
        let videos: [VideoTranscriptionCandidate] = !enabled ? [] : macBase.photos.compactMap { photo in
            guard let fileURL = photo.fileURL,
                  MediaKind.kind(of: photo) == "video" || MediaPlayback.isVideo(name: photo.name)
            else { return nil }
            return VideoTranscriptionCandidate(relativePath: photo.id, fileURL: fileURL)
        }
        let publish: @Sendable ([String: VideoTranscriptSummary]) async -> Void = { [weak self] summaries in
            guard !Task.isCancelled else { return }
            await MainActor.run {
                guard let self,
                      self.transcriptionGeneration == generation,
                      self.remoteGeneration == remote,
                      self.libraryURL?.path == rootURL.path
                else { return }
                self.replaceTranscripts(summaries)
            }
        }
        transcriptionTask = VideoTranscriptionQueue.shared.enqueue {
            guard let dataRoot = try? AlbumenDataFolder.root() else { return }
            try? VideoTranscriptStore.migrateSegments(dataRoot: dataRoot, libraryRoot: rootURL)
            if let saved = try? VideoTranscriptStore.loadLibraryIndex(dataRoot: dataRoot, libraryRoot: rootURL) {
                await publish(VideoTranscriptStore.summaries(from: saved))
            }
            guard enabled, !videos.isEmpty, !Task.isCancelled else { return }
            let engine = AppleOnDeviceTranscriptionEngine()
            let report = try? await VideoTranscriptionIndexer.runPass(
                videos: videos,
                libraryRoot: rootURL,
                dataRoot: dataRoot,
                engine: engine,
                throttleDelayMs: VideoTranscriptionPolicy.defaultThrottleDelayMs
            ) { summaries in
                Task { await publish(summaries) }
            }
            if let summaries = report?.summaries {
                await publish(summaries)
            } else if !Task.isCancelled,
                      let saved = try? VideoTranscriptStore.loadLibraryIndex(dataRoot: dataRoot, libraryRoot: rootURL) {
                await publish(VideoTranscriptStore.summaries(from: saved))
            }
        }
        #endif
    }

    func sidecarReport(for photo: LibraryPhoto) async -> SidecarReport? {
        if photo.assetLocalID != nil { return nil }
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

    /// A viewing render of a sidecar crop or rotation. The original and the
    /// sidecar are only read. The JPEG cache stays in the data folder.
    func renderedEdit(photo: LibraryPhoto, report: SidecarReport, original: CGImage) async -> CGImage? {
        let adjustments = DevelopAdjustments.combining(report.sidecars)
        guard adjustments.reproducible else { return nil }
        let digest = DevelopAdjustments.digest(of: report.sidecars)
        let photoID = photo.id
        #if os(macOS)
        let libraryPath = libraryURL?.path ?? ""
        #else
        let libraryPath = pairedMac?.libraryName ?? ""
        #endif
        let box = DevelopImageBox(original)
        let rendered = await Task.detached(priority: .userInitiated) { () -> DevelopImageBox? in
            if let root = try? AlbumenDataFolder.root(),
               let cached = DevelopCache.read(
                   dataRoot: root,
                   libraryPath: libraryPath,
                   photoID: photoID,
                   digest: digest
               )
            {
                return DevelopImageBox(cached)
            }
            guard let image = DevelopRender.image(box.image, adjustments: adjustments) else { return nil }
            if let root = try? AlbumenDataFolder.root() {
                DevelopCache.write(
                    image,
                    dataRoot: root,
                    libraryPath: libraryPath,
                    photoID: photoID,
                    digest: digest
                )
            }
            return DevelopImageBox(image)
        }.value
        return rendered?.image
    }

    private func replaceMarks(_ loaded: [String: PhotoMark]) {
        guard loaded != annotations else { return }
        annotations = loaded
        marksRevision += 1
    }

    private func storeCatalog(_ snapshot: LibraryCatalogSnapshot) {
        macBase = snapshot
        catalog = withPhone(snapshot, detail: .full)
        detail = .full
        catalogRevision += 1
        recountBackup()
        scheduleArrange()
        scheduleSmart()
    }

    private func writeMark(_ photo: LibraryPhoto, favorite: Bool?, rating: Int?, flagged: Bool?) async {
        guard photo.assetLocalID == nil || browsingPhonePhotos else { return }
        if let paired = pairedMac, photo.fileURL == nil {
            let edit = OfflineEdit.annotation(
                path: photo.id,
                favorite: favorite,
                rating: rating,
                flagged: flagged,
                updatedAtMs: OfflineEditQueue.nowMs()
            )
            if linkState != .showingCache,
               let request = RemoteLibraryRequest.updateAnnotation(
                base: paired.baseURL,
                token: paired.token,
                path: photo.id,
                favorite: favorite,
                rating: rating,
                flagged: flagged
               ),
               let (data, response) = try? await URLSession.shared.data(for: request),
               let http = response as? HTTPURLResponse, http.statusCode == 200,
               let record = AnnotationDecoder.record(from: data)
            {
                annotations[record.path] = record.mark
                marksRevision += 1
                acknowledge(edit.id)
                return
            }
            applyMarkLocal(path: photo.id, favorite: favorite, rating: rating, flagged: flagged)
            enqueue(edit)
            status = ConnectionCopy.editSaved(libraryHostName)
            if linkState == .online || linkState == .connecting {
                noteUnreachable()
                status = ConnectionCopy.editSaved(libraryHostName)
            }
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
                    rating: rating,
                    flagged: flagged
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
    var events: [LibraryEvent] {
        eventDocument.ops.isEmpty ? catalog.events : arrangedEvents
    }

    func photos(on day: String) -> [LibraryPhoto] {
        guard detail == .full else { return [] }
        if let event = events.first(where: { $0.id == day }) {
            return event.photos
        }
        return catalog.photos(on: day)
    }

#if os(macOS)
    /// The saved index plus this phone's photos, as the full library shows them.
    func slideshowCatalog(addingPhonePhotosTo base: LibraryCatalogSnapshot) -> LibraryCatalogSnapshot {
        guard selectedLibrary == nil else { return base }
        return withPhone(base, detail: .full)
    }

    func slideshowIndexForFullLibrary() -> SlideshowIndex {
        var index = SlideshowIndex(catalog: catalog, document: .empty)
        if !eventDocument.ops.isEmpty {
            index.events = eventDocument.ops.isEmpty ? catalog.events : EventLayout.apply(photos: catalog.photos, document: eventDocument)
        }
        index.marks = annotations
        index.transcripts = transcripts
        index.people = peopleClusters
        index.albums = albumBook
        return index
    }

#endif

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
            #if os(macOS)
            MacFolderAccess.shared.needsReselection = false
            #endif
            return true
        } catch {
            status = error.localizedDescription
            #if os(iOS)
            sourceLabel = url.path
            #endif
            #if os(macOS)
            ActivityLog.append(level: "error", message: "could not save the library folder")
            #endif
            return false
        }
    }

    func openFolder(_ url: URL, startup: Bool = false, restoring: Bool = false) async {
        if url.path.isEmpty {
            status = "Choose a folder first."
            return
        }
        #if os(macOS)
        if LibraryBookmark.isSandboxed {
            if let directory = opendir(url.path) {
                closedir(directory)
            } else {
                status = LibraryBookmark.reselectionMessage
                LibraryBookmark.markReselectionNeeded()
                MacFolderAccess.shared.needsReselection = true
                MacFolderAccess.shared.selectionFailure = LibraryBookmark.reselectionMessage
                ActivityLog.append(level: "error", message: "could not read the library folder")
                return
            }
        }
        // Keep the previous library if the new choice cannot be remembered.
        do {
            // Restoring already read a valid bookmark; keep that saved grant.
            if !restoring {
                try LibraryBookmark.save(url)
            }
            MacFolderAccess.shared.needsReselection = false
            MacFolderAccess.shared.selectionFailure = nil
        } catch {
            ActivityLog.append(level: "error", message: "could not save the library folder: " + error.localizedDescription)
            if !startup {
                status = error.localizedDescription
                MacFolderAccess.shared.selectionFailure = error.localizedDescription
                return
            }
            // A folder named at launch can still be read for this session.
        }
        #endif
        let switched = url.path != session.libraryPath
        if switched {
            session.switchLibrary(to: url.path)
            storeCatalog(.empty)
            annotations = [:]
            transcripts = [:]
            transcriptsRevision += 1
            transcriptionGeneration += 1
            transcriptionTask?.cancel()
            transcriptionTask = nil
            openDay = nil
            viewer = nil
        }
        pairedMac = nil
        browsingPhonePhotos = true
        #if os(iOS)
        _ = remember(url)
        #endif
        sourceLabel = url.path
        remoteGeneration += 1
        thumbs.clearRemote()
        macUnreachable = false
        macNeedsPairing = false
        #if os(macOS)
        libraryURL = url
        if switched {
            peopleCatalog = nil
            peopleCatalogPath = nil
            peopleSeenRevision = -1
            peopleEditsInFlight = 0
        }
        LanHost.shared.start(library: url)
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
            refreshing: !macBase.photos.isEmpty,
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
    var selectedLibrary: URL? { libraryURL }
    private var scanGeneration = 0
    private var scanProcess: Process?
    private var peopleCatalog: PeopleCatalog?
    private var peopleCatalogPath: String?
    private var peopleEditsInFlight = 0
    private var peopleSeenRevision = -1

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
                guard CatalogRefresh.publishesPartialList(refreshing: refreshing) else { continue }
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
                if CatalogRefresh.publishesPartialList(refreshing: refreshing), !snapshot.photos.isEmpty {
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
            if let previousDay, dayStillShown(previousDay, arranged: arrangedEvents) {
                openDay = previousDay
            } else {
                openDay = nil
            }
            if let previousViewer, catalog.photos.contains(where: { $0.id == previousViewer.id }) {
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
        beginPeopleIndex()
        beginVideoTranscription()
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
        let photos = macBase.photos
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

    /// Reads the saved people file off the main actor, then publishes the result.
    func reloadPeople() {
        let path = libraryURL?.path
        Task {
            guard let people = await ensurePeopleCatalog() else { return }
            let snapshot = await people.snapshot()
            guard libraryURL?.path == path else { return }
            adoptPeople(snapshot, fromEdit: false)
        }
    }

    func beginPeopleIndex() {
        peopleGeneration += 1
        let generation = peopleGeneration
        let path = libraryURL?.path
        // The array is copy-on-write, so handing it over costs nothing.
        let photos = macBase.photos
        Task(priority: .background) {
            guard let path, let people = await self.ensurePeopleCatalog(), self.libraryURL?.path == path else {
                return
            }
            await self.runPeopleIndex(photos, generation: generation, people: people)
        }
    }

    private func ensurePeopleCatalog() async -> PeopleCatalog? {
        guard let root = try? AlbumenDataFolder.root(), let path = libraryURL?.path, !path.isEmpty else {
            return nil
        }
        if let peopleCatalog, peopleCatalogPath == path {
            return peopleCatalog
        }
        let created = await Task.detached(priority: .utility) {
            PeopleCatalog(dataRoot: root, libraryPath: path)
        }.value
        guard libraryURL?.path == path else { return nil }
        if let peopleCatalog, peopleCatalogPath == path {
            return peopleCatalog
        }
        peopleCatalog = created
        peopleCatalogPath = path
        peopleSeenRevision = -1
        return created
    }

    private func isCurrentPeopleIndex(_ generation: Int) -> Bool {
        peopleGeneration == generation
    }

    /// Waits while indexing is paused. False when a newer index replaced this one.
    private func waitForPeopleIndex(_ generation: Int) async -> Bool {
        while peoplePaused, peopleGeneration == generation {
            try? await Task.sleep(nanoseconds: 300_000_000)
        }
        return peopleGeneration == generation
    }

    private func publishPeople(_ snapshot: PeopleCatalog.Snapshot, generation: Int) {
        guard peopleGeneration == generation else { return }
        guard adoptPeople(snapshot, fromEdit: false) else { return }
        peopleStatus = "Indexed \(snapshot.file.processed.count) photos"
    }

    private func finishPeople(_ snapshot: PeopleCatalog.Snapshot, generation: Int) {
        guard peopleGeneration == generation else { return }
        if adoptPeople(snapshot, fromEdit: false) {
            peopleStatus = snapshot.file.clusters.isEmpty ? "No people or pets yet" : "People and pets are ready"
        } else if peopleEditsInFlight == 0 {
            peopleStatus = peopleClusters.isEmpty ? "No people or pets yet" : "People and pets are ready"
        }
    }

    /// Reads and writes the people file through `PeopleCatalog`, and clusters
    /// faces on a background task. The main actor only hears small, throttled
    /// results, so scrolling and clicking stay smooth on a very large library.
    private func runPeopleIndex(
        _ photos: [LibraryPhoto],
        generation: Int,
        people: PeopleCatalog
    ) async {
        let state = await PeopleIndexState.make(photos: photos, catalog: people)
        let publishEvery: TimeInterval = 2
        var lastPublish = Date()
        var index = 0
        while index < state.pending.count {
            if !(await waitForPeopleIndex(generation)) { return }
            let end = min(index + 2, state.pending.count)
            let batch = Array(state.pending[index..<end])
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
            if peopleGeneration != generation { return }
            let step = await state.absorb(faces, batch: batch.map(\.0))
            if Date().timeIntervalSince(lastPublish) >= publishEvery {
                lastPublish = Date()
                publishPeople(step, generation: generation)
            }
        }
        let final = await state.finish()
        finishPeople(final, generation: generation)
    }

    /// Publishes a catalog snapshot. Index updates wait while a rename or merge
    /// is being recorded, and an older snapshot never replaces a newer one.
    @discardableResult
    private func adoptPeople(_ snapshot: PeopleCatalog.Snapshot, fromEdit: Bool) -> Bool {
        if snapshot.revision < peopleSeenRevision { return false }
        if !fromEdit {
            if peopleEditsInFlight > 0 { return false }
            if snapshot.revision == peopleSeenRevision { return false }
        }
        peopleSeenRevision = max(peopleSeenRevision, snapshot.revision)
        if snapshot.file.clusters != peopleClusters {
            peopleClusters = snapshot.file.clusters
            peopleRevision += 1
        }
        rejectedMergePairs = Set(snapshot.file.rejectedPairs)
        if let focus = peopleFilter,
           let cluster = snapshot.file.clusters.first(where: { $0.id == focus.id })
        {
            peopleFilter = PeopleFocus(cluster)
        }
        return true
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

    /// The pins for one map region.
    func placePage(for region: MapRegion) async -> PlacePage? {
        #if os(macOS)
        let points = geoPoints
        return await Task.detached(priority: .userInitiated) {
            let clusters = PlaceClusterer.cluster(points, region: region)
            return PlacePage(clusters: clusters, total: points.count, inView: clusters.reduce(0) { $0 + $1.count })
        }.value
        #else
        if let store = PreviewStore.standard(), store.geoCount > 0 {
            let edges = region.edges
            return await Task.detached(priority: .userInitiated) {
                let view = PreviewBounds(minLat: edges.minLat, maxLat: edges.maxLat, minLon: edges.minLon, maxLon: edges.maxLon)
                return PlacePage.decode(store.placeClusters(view: view, columns: 8))
            }.value
        }
        guard let paired = pairedMac,
              let request = RemoteLibraryRequest.placeClusters(base: paired.baseURL, token: paired.token, region: region.edges),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200
        else { return nil }
        return await Task.detached(priority: .utility) { PlacePage.decode(data) }.value
        #endif
    }

    func preparePlacePins() {
        placePins.provider = { [weak self] region in
            await self?.placePage(for: region)
        }
    }

    /// Opens the photos in one pin. A pin made on the Mac asks for its ids now.
    func openPlace(_ cluster: PlaceCluster) async {
        if !cluster.photoIDs.isEmpty {
            show(place: Set(cluster.photoIDs))
            return
        }
        #if !os(macOS)
        if let store = PreviewStore.standard(), store.geoCount > 0, let box = cluster.bounds {
            let area = PreviewBounds(minLat: box.minLat, maxLat: box.maxLat, minLon: box.minLon, maxLon: box.maxLon)
            let found = await Task.detached(priority: .userInitiated) {
                PlacePage.ids(from: store.placePhotos(in: area, limit: 20_000))
            }.value
            if let found {
                show(place: Set(found))
                return
            }
        }
        guard let paired = pairedMac, let box = cluster.bounds,
              let request = RemoteLibraryRequest.placePhotos(base: paired.baseURL, token: paired.token, bounds: box),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200,
              let ids = await Task.detached(priority: .utility, operation: { PlacePage.ids(from: data) }).value
        else {
            placePins.setMessage(PlaceCopy.macUnreachable)
            return
        }
        show(place: Set(ids))
        #endif
    }

    func show(place ids: Set<String>) {
        placeIDs = ids
        peopleFilter = nil
        showingPlaces = false
        section = .photos
        openDay = nil
    }

    func showPerson(_ cluster: PeopleCluster) {
        peopleFilter = PeopleFocus(cluster)
        peopleMessage = ""
        #if !os(macOS)
        if cluster.members.isEmpty, cluster.memberCount > 0, let paired = pairedMac {
            let id = cluster.id
            peopleMembersLoading = true
            Task { await loadPersonMembers(id: id, paired: paired) }
        }
        #endif
        placeIDs = nil
        showingPeople = false
        showingPlaces = false
        section = .photos
        openDay = nil
        favoritesOnly = false
    }

    #if !os(macOS)
    /// A phone holds only each album's count. The photo list for one person
    /// comes from the Mac when that person is opened.
    private func loadPersonMembers(id: String, paired: PairedMac) async {
        defer { peopleMembersLoading = false }
        if let saved = PreviewStore.standard()?.doc(PreviewDocs.person(id)) {
            let loaded = await Task.detached(priority: .utility) { PeopleStore.decode(saved) }.value
            if let cluster = loaded.clusters.first, !cluster.members.isEmpty, peopleFilter?.id == id {
                peopleFilter?.members = Set(cluster.members)
                if let index = peopleClusters.firstIndex(where: { $0.id == id }) {
                    peopleClusters[index].memberCount = cluster.members.count
                }
                return
            }
        }
        guard let request = RemoteLibraryRequest.person(base: paired.baseURL, token: paired.token, id: id),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200
        else {
            peopleMessage = PeopleCopy.photosUnreachable
            return
        }
        let loaded = await Task.detached(priority: .utility) { PeopleStore.decode(data) }.value
        guard let cluster = loaded.clusters.first, peopleFilter?.id == id else { return }
        peopleFilter?.members = Set(cluster.members)
        if let index = peopleClusters.firstIndex(where: { $0.id == id }) {
            peopleClusters[index].memberCount = cluster.members.count
        }
    }
    #endif

    func closePerson() {
        peopleFilter = nil
        showingPeople = true
    }

    /// The index for the current library, built once per catalog change on a
    /// background task. Callers that only need one photo never scan the library.
    private func currentPhotoIndex() async -> PhotoIndex {
        if let photoIndex, photoIndex.revision == catalogRevision {
            return photoIndex
        }
        let photos = catalog.photos
        let revision = catalogRevision
        let built = await Task.detached(priority: .userInitiated) {
            PhotoIndex(photos: photos, revision: revision)
        }.value
        if catalogRevision == revision {
            photoIndex = built
        }
        return built
    }

    func faceThumb(for focus: PeopleFocus) async -> CGImage? {
        #if os(macOS)
        let libraryPath = libraryURL?.path ?? ""
        #else
        let libraryPath = pairedMac?.libraryName ?? ""
        #endif
        let root = try? AlbumenDataFolder.root()
        if let root, !libraryPath.isEmpty {
            let clusterID = focus.id
            let cached = await Task.detached(priority: .utility) {
                FaceImageBox.read(dataRoot: root, libraryPath: libraryPath, clusterID: clusterID)
            }.value
            if let cached { return cached.image }
        }
        #if !os(macOS)
        if let paired = pairedMac {
            if let saved = await thumbs.macFace(base: paired.baseURL, token: paired.token, id: focus.id) {
                return saved
            }
            if let cover = await thumbs.coverThumb(path: focus.coverPath) {
                let box = FaceImageBox(cover)
                let cropped = await Task.detached(priority: .utility) {
                    FaceCrop.portrait(box.image, x: focus.cropX, y: focus.cropY, width: focus.cropW, height: focus.cropH)
                        .map(FaceImageBox.init)
                }.value
                return cropped?.image ?? cover
            }
            return nil
        }
        #endif
        // Finding the cover used to scan the whole catalog on the main thread,
        // once per avatar, with slow string compares. The People screen shows
        // every avatar at once, so the window stopped responding.
        let index = await currentPhotoIndex()
        let cover = focus.coverPath
        let members = focus.members
        let photo = await Task.detached(priority: .userInitiated) {
            index.photo(cover: cover, members: members)
        }.value
        guard let photo else { return nil }
        // The grid preview (about 640 pixels on its short side) is the sharpest
        // preview already saved. Browser thumbnails can be 120 pixels, which made
        // small faces only a few pixels wide. Originals are never opened here.
        var source: CGImage?
        var fromGridPreview = false
        if let root {
            // The face box belongs to the cover. A member preview cropped with that box is the wrong face.
            let paths = [cover]
            let preview = await Task.detached(priority: .userInitiated) {
                GridPreviewReader.image(dataRoot: root, paths: paths).map(FaceImageBox.init)
            }.value
            if let preview {
                source = preview.image
                fromGridPreview = min(preview.image.width, preview.image.height) >= 400
            }
        }
        if source == nil, photo.id == cover {
            await thumbs.loadThumb(photo)
            source = thumbs.image(for: photo.id)
        }
        guard let source else { return nil }
        let box = FaceImageBox(source)
        let cropX = focus.cropX
        let cropY = focus.cropY
        let cropW = focus.cropW
        let cropH = focus.cropH
        let cropped = await Task.detached(priority: .utility) {
            FaceCrop.portrait(box.image, x: cropX, y: cropY, width: cropW, height: cropH).map(FaceImageBox.init)
        }.value
        guard let cropped else { return source }
        // Keep a crop only when it came from the grid preview, so a small
        // fallback thumbnail is tried again once the preview exists.
        if fromGridPreview, let root, !libraryPath.isEmpty {
            let clusterID = focus.id
            await Task.detached(priority: .utility) {
                FaceThumbStore.write(cropped.image, dataRoot: root, libraryPath: libraryPath, clusterID: clusterID)
            }.value
        }
        return cropped.image
    }

    func renamePerson(_ id: String, name: String) {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        peopleClusters = VisionClusterer.rename(peopleClusters, id: id, name: trimmed)
        if peopleFilter?.id == id {
            peopleFilter?.name = trimmed
        }
        rememberPeople(.rename(id: id, name: trimmed))
    }

    func hidePerson(_ id: String, hidden: Bool) {
        peopleClusters = VisionClusterer.setHidden(peopleClusters, id: id, hidden: hidden)
        if hidden, peopleFilter?.id == id {
            closePerson()
        }
        rememberPeople(.hide(id: id, hidden: hidden))
    }

    func favoritePerson(_ id: String, favorite: Bool) {
        peopleClusters = VisionClusterer.setFavorite(peopleClusters, id: id, favorite: favorite)
        if peopleFilter?.id == id {
            peopleFilter?.favorite = favorite
        }
        rememberPeople(.favorite(id: id, favorite: favorite))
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
        rememberPeople(.keyPhoto(id: id, path: path))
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
        rememberPeople(.removeMember(id: id, path: path))
    }

    func mergePerson(_ source: String, into target: String) {
        guard let merged = VisionClusterer.merge(peopleClusters, source: source, into: target) else { return }
        peopleClusters = merged
        if peopleFilter?.id == source || peopleFilter?.id == target,
           let cluster = merged.first(where: { $0.id == target }) {
            peopleFilter = PeopleFocus(cluster)
        }
        rememberPeople(.merge(source: source, into: target))
    }

    func dismissMerge(_ left: String, _ right: String) {
        rejectedMergePairs.insert(VisionClusterer.pairKey(left, right))
        rememberPeople(.dismiss(left: left, right: right))
    }

    private func rememberPeople(_ edit: PeopleEdit) {
        peopleRevision += 1
        #if os(macOS)
        peopleEditsInFlight += 1
        let path = libraryURL?.path
        Task {
            defer { peopleEditsInFlight -= 1 }
            guard let path, let root = try? AlbumenDataFolder.root() else { return }
            let people: PeopleCatalog
            if let peopleCatalog, peopleCatalogPath == path {
                people = peopleCatalog
            } else {
                people = await Task.detached(priority: .utility) {
                    PeopleCatalog(dataRoot: root, libraryPath: path)
                }.value
                if libraryURL?.path == path {
                    peopleCatalog = people
                    peopleCatalogPath = path
                }
            }
            guard let snapshot = try? await people.apply(edit) else { return }
            guard libraryURL?.path == path else { return }
            adoptPeople(snapshot, fromEdit: true)
        }
        #else
        let body = edit.requestBody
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
        await loadSavedPeople()
        guard let request = RemoteLibraryRequest.people(base: paired.baseURL, token: paired.token, summary: true),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200
        else {
            if peopleClusters.isEmpty {
                peopleStatus = PeopleCopy.macUnreachable
            }
            return
        }
        PreviewStore.standard()?.setDoc(PreviewDocs.peopleSummary, data)
        let loaded = await Task.detached(priority: .utility) { PeopleStore.decode(data) }.value
        if loaded.clusters != peopleClusters {
            peopleClusters = loaded.clusters
            peopleRevision += 1
        }
        rejectedMergePairs = Set(loaded.rejectedPairs)
        peopleStatus = loaded.clusters.isEmpty ? "No people or pets yet" : "People and pets are ready"
    }

    /// The people this phone saved last time, shown before the Mac is asked.
    func loadSavedPeople() async {
        guard peopleClusters.isEmpty, let data = PreviewStore.standard()?.doc(PreviewDocs.peopleSummary) else { return }
        let loaded = await Task.detached(priority: .utility) { PeopleStore.decode(data) }.value
        guard peopleClusters.isEmpty, !loaded.clusters.isEmpty else { return }
        peopleClusters = loaded.clusters
        peopleRevision += 1
        rejectedMergePairs = Set(loaded.rejectedPairs)
        peopleStatus = "People and pets are ready"
    }

    /// The People screen asks again when it opens, so it never waits on a scan.
    func refreshPeople() async {
        #if !os(macOS)
        if let paired = pairedMac {
            await loadRemotePeople(paired)
        } else {
            await loadSavedPeople()
        }
        #endif
    }

    /// A phone never downloads every located photo. The pins come from the
    /// Mac for the region on screen, so there is nothing to load up front.
    func loadRemotePlaces(_ paired: PairedMac) async {
        placePins.refresh()
    }

    /// Verification only: make the next library read apply the catalog again.
    func forgetCatalogTextForVerification() {
        latestCatalog = ""
    }

    func connectMac(_ paired: PairedMac) async {
        remoteGeneration += 1
        if linkState != .online { lastConnectionRequest = .pending }
        let generation = remoteGeneration
        browsingPhonePhotos = false
        onMacShown?()
        let keep = !macBase.photos.isEmpty || !macBase.events.isEmpty
        if paired.baseURL != pairedMac?.baseURL {
            remoteSeen = -1
        }
        pairedMac = paired
        thumbs.useRemote(base: paired.baseURL, token: paired.token, resetMemory: !keep)
        sourceLabel = paired.libraryName
        macUnreachable = false
        macNeedsPairing = false
        if keep {
            session.switchLibrary(to: paired.baseURL)
            if linkState != .online {
                connectionPill = ConnectionCopy.connecting(libraryHostName)
                linkState = .showingCache
            }
        } else {
            busy = true
            status = "Opening \(paired.libraryName)…"
            connectionPill = ConnectionCopy.looking(libraryHostName)
            linkState = .connecting
            session.switchLibrary(to: paired.baseURL)
            storeCatalog(.empty)
            annotations = [:]
            transcripts = [:]
            transcriptsRevision += 1
            transcriptionGeneration += 1
            transcriptionTask?.cancel()
            transcriptionTask = nil
            openDay = nil
            viewer = nil
        }
        var activePaired = paired
        var triedFailover = false
        var lastSeen = remoteSeen
        while generation == remoteGeneration && !Task.isCancelled {
            let info = await Self.fetchLibrary(activePaired)
            guard generation == remoteGeneration else { return }
            switch info {
            case .unauthorized, .unreachable:
                let wasUnauthorized: Bool = if case .unauthorized = info { true } else { false }
                if !triedFailover, !activePaired.hostID.isEmpty {
                    triedFailover = true
                    switch await resolveReachableEndpoint(allowCellular: true, allowConstrained: true) {
                    case let .resolved(hit):
                        guard generation == remoteGeneration else { return }
                        rememberEndpoints(hit.endpoints, hostID: activePaired.hostID, workingURL: hit.baseURL)
                        if hit.baseURL != activePaired.baseURL {
                            activePaired.baseURL = hit.baseURL
                            applyRetargetInPlace(hit.baseURL)
                            lastSeen = -1
                        }
                        continue
                    case .unauthorized:
                        guard generation == remoteGeneration else { return }
                        noteNeedsPairing()
                        return
                    case .unreachable:
                        break
                    }
                }
                if wasUnauthorized {
                    noteNeedsPairing()
                } else {
                    noteUnreachable()
                }
                return
            case let .ready(library):
                triedFailover = false
                rememberHost(library.hostID)
                rememberEndpoints(
                    library.endpoints,
                    hostID: library.hostID.isEmpty ? activePaired.hostID : library.hostID,
                    workingURL: activePaired.baseURL
                )
                let scanning = library.scanning
                if !scanning || library.seen != lastSeen || macBase.photos.isEmpty {
                    switch await Self.fetchCatalog(activePaired) {
                    case .unauthorized:
                        noteNeedsPairing()
                        return
                    case .unreachable:
                        noteUnreachable()
                        return
                    case .notViewer:
                        showViewerOff()
                        return
                    case let .ready(data):
                        let known = detail == .full && !macBase.photos.isEmpty ? latestCatalog : ""
                        let decoded = await Task.detached(priority: .userInitiated) { () -> (String, LibraryCatalogSnapshot?) in
                            let text = String(data: data, encoding: .utf8) ?? ""
                            if !known.isEmpty, SameText.bytes(text, known) {
                                return (text, nil)
                            }
                            return (text, LibraryCatalogBuilder.snapshot(of: RemoteCatalog.photos(from: text)))
                        }.value
                        guard generation == remoteGeneration else { return }
                        loadPending = false
                        if let snapshot = decoded.1 {
                            latestCatalog = decoded.0
                            let previousDay = openDay
                            let previousViewer = viewer
                            storeCatalog(snapshot)
                            if let previousDay, dayStillShown(previousDay, arranged: arrangedEvents) {
                                openDay = previousDay
                            } else {
                                openDay = nil
                            }
                            if let previousViewer, catalog.photos.contains(where: { $0.id == previousViewer.id }) {
                                viewer = previousViewer
                            } else {
                                viewer = nil
                            }
                            session.showCached(snapshot.photos.map(\.id))
                        }
                    }
                }
                guard generation == remoteGeneration else { return }
                let count = macBase.photos.count
                viewingPaused = false
                status = MacLibraryStatus.text(
                    libraryName: paired.libraryName,
                    photoCount: count,
                    scanning: scanning,
                    seen: library.seen
                )
                busy = scanning
                lastSeen = library.seen
                remoteSeen = library.seen
                if !scanning {
                    await flushQueuedEdits()
                    guard generation == remoteGeneration else { return }
                    await reloadMarks()
                    await reloadTranscripts()
                    await loadRemotePlaces(activePaired)
                    await loadRemotePeople(activePaired)
                    await reloadOrganize()
                    await archiveLibrary(activePaired)
                    lastConnectionRequest = .answered
                    applyReach(reach.reached())
                    refreshPreviewCacheSize()
                    onMacOnline?()
                    return
                }
                try? await Task.sleep(nanoseconds: 3_000_000_000)
            }
        }
    }

    /// The first thing a paired phone does. It only sets names and the reconnect
    /// state, so the first frame never waits on the saved library or the Mac.
    func beginPaired(_ paired: PairedMac, hasSavedLibrary: Bool) {
        pairedMac = paired
        thumbs.useRemote(base: paired.baseURL, token: paired.token, resetMemory: false)
        sourceLabel = paired.libraryName
        loadPending = true
        status = LibraryContent.loadingText(libraryName: paired.libraryName, photoCount: nil)
        bootReach(paired: true, hasCache: hasSavedLibrary)
        startPreviewSync()
    }

    /// Shows the saved days first, then the saved photos. Both are read off the
    /// main thread. The days come from a small summary file, so Events can draw
    /// almost at once. The photos follow unless the Mac answered first.
    func loadSavedLibrary() async {
        guard let root = try? AlbumenDataFolder.root() else { return }
        let early = await Task.detached(priority: .userInitiated) { () -> (SavedEventsSummary?, SavedLibrarySnapshot?) in
            if let summary = SavedEventsStore.load(directory: root) {
                return (summary, nil)
            }
            guard let snapshot = LibrarySnapshotStore.load(directory: root) else { return (nil, nil) }
            let summary = SavedEventsSummary.scan(
                catalog: snapshot.catalog,
                libraryName: snapshot.libraryName,
                savedAtMs: snapshot.savedAtMs
            )
            try? SavedEventsStore.save(summary, directory: root)
            return (summary, snapshot)
        }.value
        if let summary = early.0 {
            showSummary(summary)
            LaunchTrace.mark("events-drawn days=\(summary.rows.count) photos=\(summary.photoCount)")
        }
        if detail == .full, !macBase.photos.isEmpty { return }
        let prepared = await Task.detached(priority: .userInitiated) { () -> PreparedSavedLibrary? in
            if let snapshot = early.1 {
                return PreparedSavedLibrary.prepare(snapshot)
            }
            return PreparedSavedLibrary.load(directory: root)
        }.value
        guard let prepared else {
            if detail == .full, macBase.photos.isEmpty, linkState == .showingCache {
                bootReach(paired: pairedMac != nil, hasCache: false)
            }
            loadPending = false
            if linkState != .connecting { busy = false }
            return
        }
        showSaved(prepared)
    }

#if os(macOS)
    /// Puts the library into its summary state for the opt-in slideshow drive only.
    func showSummaryForSlideshowDrive(_ summary: SavedEventsSummary, open: String?) {
        guard ProcessInfo.processInfo.environment["ALBUMEN_MAC_DRIVE"] != nil,
              ProcessInfo.processInfo.environment["ALBUMEN_MAC_DRIVE_SLIDESHOW"] == "1" else { return }
        macBase = LibraryCatalogSnapshot(photos: [], events: summary.events(), byDay: [:])
        catalog = macBase
        detail = .summary
        catalogRevision += 1
        openDay = open
    }

#endif

    func showSummary(_ summary: SavedEventsSummary) {
        guard macBase.photos.isEmpty, macBase.events.isEmpty, linkState != .online else { return }
        if !summary.libraryName.isEmpty {
            sourceLabel = summary.libraryName
        }
        macBase = LibraryCatalogSnapshot(photos: [], events: summary.events(), byDay: [:])
        catalog = withPhone(macBase, detail: .summary)
        catalogRevision += 1
        detail = .summary
        recountBackup()
        savedPhotoCount = summary.photoCount
        summaryMediaCounts = summary.mediaCounts
        summaryMediaMixed = summary.mediaMixed
        busy = false
        status = "\(PhotoCountText.line(summary.photoCount)) in \(sourceLabel). Loading photos…"
        if linkState == .connecting {
            linkState = .showingCache
            connectionPill = ConnectionCopy.connecting(libraryHostName)
        }
    }

    func showSaved(_ prepared: PreparedSavedLibrary) {
        guard macBase.photos.isEmpty, linkState != .online, let paired = pairedMac else { return }
        loadPending = false
        if latestCatalog.isEmpty {
            latestCatalog = prepared.catalogText
        }
        if !prepared.libraryName.isEmpty {
            sourceLabel = prepared.libraryName
        }
        storeCatalog(prepared.catalog)
        eventDocument = prepared.events
        albumBook = prepared.albums
        if prepared.smart != smartBook {
            smartBook = prepared.smart
            scheduleSmart()
        }
        geoPoints = prepared.places
        peopleClusters = prepared.people.clusters
        rejectedMergePairs = Set(prepared.people.rejectedPairs)
        peopleRevision += 1
        replaceMarks(prepared.marks)
        replaceTranscripts(prepared.transcripts)
        setTranscriptionStatus(prepared.transcriptionStatus)
        session.switchLibrary(to: paired.baseURL)
        session.showCached(macBase.photos.map(\.id))
        busy = false
        if linkState == .connecting {
            linkState = .showingCache
            connectionPill = ConnectionCopy.connecting(libraryHostName)
        }
        // Showing the saved library is a refresh, not a new place. Keep the day and photo the user opened.
        let previousDay = openDay
        let previousViewer = viewer
        if let previousDay, dayStillShown(previousDay, arranged: arrangedEvents) || previousDay.hasPrefix("e") {
            openDay = previousDay
        } else {
            openDay = nil
        }
        if let previousViewer, catalog.photos.contains(where: { $0.id == previousViewer.id }) {
            viewer = previousViewer
        } else {
            viewer = nil
        }
        status = MacLibraryStatus.saved(libraryName: sourceLabel, photoCount: macBase.photos.count)
        scheduleArrange()
        refreshPreviewCacheSize()
        if summaryMediaCounts.isEmpty, let root = try? AlbumenDataFolder.root() {
            let full = macBase
            let name = sourceLabel
            Task.detached(priority: .utility) {
                try? SavedEventsStore.save(SavedEventsSummary.make(libraryName: name, catalog: full), directory: root)
            }
        }
    }

    private var bonjourEndpoints: [String] = []

    func rememberBonjourEndpoint(_ baseURL: String) {
        guard let clean = EndpointBook.normalize(baseURL) else { return }
        bonjourEndpoints.removeAll { $0 == clean }
        bonjourEndpoints.insert(clean, at: 0)
        if bonjourEndpoints.count > 8 {
            bonjourEndpoints = Array(bonjourEndpoints.prefix(8))
        }
        if let hostID = pairedMac?.hostID, !hostID.isEmpty {
            rememberEndpoints([clean], hostID: hostID, workingURL: nil)
        }
    }

    func rememberEndpoints(_ endpoints: [String], hostID: String, workingURL: String?) {
        guard let root = try? AlbumenDataFolder.root() else { return }
        var book = EndpointBookStore.load(directory: root)
        let before = book
        book.merge(discovered: endpoints, hostID: hostID, workingURL: workingURL)
        if book != before {
            try? EndpointBookStore.save(book, directory: root)
        }
    }

    func currentEndpointBook() -> EndpointBook {
        guard let root = try? AlbumenDataFolder.root() else { return EndpointBook() }
        return EndpointBookStore.load(directory: root)
    }

    func addManualEndpoint(_ raw: String) async -> (added: String?, error: String?) {
        guard let root = try? AlbumenDataFolder.root() else {
            return (nil, "Could not open Albumen's data folder.")
        }
        var book = EndpointBookStore.load(directory: root)
        let defaultPort = pairedMac.flatMap { EndpointBook.port(of: $0.baseURL) }
        guard let clean = book.addManual(raw, defaultPort: defaultPort) else {
            return (nil, "Enter a valid address, such as 100.64.1.2:47821 or host.ts.net.")
        }
        if let hostID = pairedMac?.hostID, !hostID.isEmpty, book.hostID.isEmpty {
            book.hostID = hostID
        }
        try? EndpointBookStore.save(book, directory: root)
        wakeReach()
        return (clean, nil)
    }

    func removeManualEndpoint(_ url: String) {
        guard let root = try? AlbumenDataFolder.root() else { return }
        var book = EndpointBookStore.load(directory: root)
        book.removeManual(url)
        try? EndpointBookStore.save(book, directory: root)
    }

    func resolveReachableEndpoint(allowCellular: Bool, allowConstrained: Bool) async -> EndpointResolutionOutcome {
        guard let current = pairedMac, !current.hostID.isEmpty else { return .unreachable }
        let book = currentEndpointBook()
        let candidates = book.orderedCandidates(bonjour: bonjourEndpoints, currentBase: current.baseURL)
        guard !candidates.isEmpty else { return .unreachable }
        let token = current.token
        let hostID = current.hostID
        return await EndpointResolver.resolve(
            candidates: candidates,
            savedHostID: hostID
        ) { candidate in
            await EndpointResolver.httpProbe(
                baseURL: candidate,
                token: token,
                savedHostID: hostID,
                allowCellular: allowCellular,
                allowConstrained: allowConstrained
            )
        }
    }

    private func applyRetargetInPlace(_ baseURL: String) {
        guard var current = pairedMac, current.baseURL != baseURL, !baseURL.isEmpty else { return }
        current.baseURL = baseURL
        pairedMac = current
        remoteSeen = -1
        thumbs.useRemote(base: baseURL, token: current.token, resetMemory: false)
        if let root = try? AlbumenDataFolder.root() {
            try? PairingStore.save(current, directory: root)
        }
        startPreviewSync()
    }

    func retarget(baseURL: String) {
        guard var current = pairedMac, current.baseURL != baseURL, !baseURL.isEmpty else { return }
        current.baseURL = baseURL
        pairedMac = current
        remoteSeen = -1
        remoteGeneration += 1
        thumbs.useRemote(base: baseURL, token: current.token, resetMemory: false)
        if let root = try? AlbumenDataFolder.root() {
            try? PairingStore.save(current, directory: root)
        }
        startPreviewSync()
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
                let endpoints = RemoteLibraryRequest.pairedEndpoints(json: data)
                rememberEndpoints(endpoints, hostID: paired.hostID, workingURL: base)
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

    private var arrangeGeneration = 0
    private var smartGeneration = 0
    private var organizeGeneration = 0

    func eventTitle(_ id: String) -> String {
        events.first { $0.id == id }?.title ?? (id.isEmpty || id == "undated" ? "No date" : id)
    }

    func selectedAlbum() -> LibraryAlbum? {
        guard let albumID else { return nil }
        return albumBook.albums.first { $0.id == albumID }
    }

    func selectedSmartAlbum() -> SmartAlbum? {
        guard let smartAlbumID else { return nil }
        return smartBook.albums.first { $0.id == smartAlbumID }
    }

    func clearCollection() {
        flaggedOnly = false
        albumID = nil
        smartAlbumID = nil
        smartMatches = []
    }

    func showFlagged() {
        clearCollection()
        flaggedOnly = true
        favoritesOnly = false
        section = .photos
        openDay = nil
        showingPlaces = false
        showingPeople = false
        placeIDs = nil
        peopleFilter = nil
    }

    func showAlbum(_ id: String) {
        clearCollection()
        albumID = id
        section = .photos
        openDay = nil
        showingPlaces = false
        showingPeople = false
    }

    func showSmartAlbum(_ id: String) {
        clearCollection()
        smartAlbumID = id
        section = .photos
        openDay = nil
        showingPlaces = false
        showingPeople = false
        scheduleSmart()
    }

    func reloadOrganize() async {
        let generation = organizeGeneration
        if let paired = pairedMac {
            async let events = Self.fetchBody(RemoteLibraryRequest.events(base: paired.baseURL, token: paired.token))
            async let albums = Self.fetchBody(RemoteLibraryRequest.albums(base: paired.baseURL, token: paired.token))
            async let smart = Self.fetchBody(RemoteLibraryRequest.smartAlbums(base: paired.baseURL, token: paired.token))
            let loaded = await (events, albums, smart)
            guard generation == organizeGeneration else { return }
            if let data = loaded.0 {
                let document = OrganizeStore.decodeEvents(data)
                if document != eventDocument {
                    eventDocument = document
                    scheduleArrange()
                }
            }
            if let data = loaded.1 {
                albumBook = OrganizeStore.decodeAlbums(data)
            }
            if let data = loaded.2 {
                let book = OrganizeStore.decodeSmart(data)
                if book != smartBook {
                    smartBook = book
                    scheduleSmart()
                }
            }
            replayQueuedOrganize()
            return
        }
        let libraryPath = localLibraryPath()
        guard !libraryPath.isEmpty else { return }
        let loaded = await Task.detached { () -> (EventDocument, AlbumBook, SmartBook) in
            guard let root = try? AlbumenDataFolder.root() else { return (.empty, .empty, .empty) }
            return (
                OrganizeStore.loadEvents(dataRoot: root, libraryPath: libraryPath),
                OrganizeStore.loadAlbums(dataRoot: root, libraryPath: libraryPath),
                OrganizeStore.loadSmart(dataRoot: root, libraryPath: libraryPath)
            )
        }.value
        guard generation == organizeGeneration else { return }
        if loaded.0 != eventDocument {
            eventDocument = loaded.0
            scheduleArrange()
        }
        if loaded.1 != albumBook { albumBook = loaded.1 }
        if loaded.2 != smartBook {
            smartBook = loaded.2
            scheduleSmart()
        }
    }

    func mergeEvents(_ ids: [String]) async {
        if pairedMac != nil {
            let key = "events:merge:" + ids.sorted().joined(separator: ",")
            if let data = await deliverOrganize(
                path: "/v1/events",
                body: ["op": "merge", "sources": ids],
                key: key,
                applyLocal: {
                    var document = self.eventDocument
                    guard EventLayout.merge(&document, sources: ids) != nil else { return false }
                    self.eventDocument = document
                    self.scheduleArrange()
                    return true
                }
            ) {
                adoptEvents(data)
            }
            return
        }
        var document = eventDocument
        guard EventLayout.merge(&document, sources: ids) != nil else { return }
        await saveEvents(document)
    }

    func splitEvent(_ id: String, at path: String) async {
        if pairedMac != nil {
            if let data = await deliverOrganize(
                path: "/v1/events",
                body: ["op": "split", "from": id, "at": path],
                key: "events:split:\(id):\(path)",
                applyLocal: {
                    var document = self.eventDocument
                    guard EventLayout.split(&document, from: id, at: path) != nil else { return false }
                    self.eventDocument = document
                    self.scheduleArrange()
                    return true
                }
            ) {
                adoptEvents(data)
            }
            return
        }
        var document = eventDocument
        guard EventLayout.split(&document, from: id, at: path) != nil else { return }
        await saveEvents(document)
    }

    func renameEvent(_ id: String, title: String) async {
        if pairedMac != nil {
            if let data = await deliverOrganize(
                path: "/v1/events",
                body: ["op": "rename", "id": id, "title": title],
                key: "events:rename:\(id)",
                applyLocal: {
                    var document = self.eventDocument
                    guard EventLayout.rename(&document, id: id, title: title) else { return false }
                    self.eventDocument = document
                    self.scheduleArrange()
                    return true
                }
            ) {
                adoptEvents(data)
            }
            return
        }
        var document = eventDocument
        guard EventLayout.rename(&document, id: id, title: title) else { return }
        await saveEvents(document)
    }

    func movePhotos(_ paths: [String], to eventID: String) async {
        if pairedMac != nil {
            if let data = await deliverOrganize(
                path: "/v1/events",
                body: ["op": "move", "paths": paths, "to": eventID],
                key: "events:move:" + paths.sorted().joined(separator: ","),
                applyLocal: {
                    var document = self.eventDocument
                    guard EventLayout.move(&document, paths: paths, to: eventID) else { return false }
                    self.eventDocument = document
                    self.scheduleArrange()
                    return true
                }
            ) {
                adoptEvents(data)
            }
            return
        }
        var document = eventDocument
        guard EventLayout.move(&document, paths: paths, to: eventID) else { return }
        await saveEvents(document)
    }

    func reorderEvents(_ ids: [String]) async {
        if pairedMac != nil {
            if let data = await deliverOrganize(
                path: "/v1/events",
                body: ["op": "order", "ids": ids],
                key: "events:order",
                applyLocal: {
                    var document = self.eventDocument
                    guard EventLayout.order(&document, ids: ids) else { return false }
                    self.eventDocument = document
                    self.scheduleArrange()
                    return true
                }
            ) {
                adoptEvents(data)
            }
            return
        }
        var document = eventDocument
        guard EventLayout.order(&document, ids: ids) else { return }
        await saveEvents(document)
    }

    func undoOrganize() async {
        if pairedMac != nil {
            let stamp = OfflineEditQueue.nowMs()
            if let data = await deliverOrganize(
                path: "/v1/events",
                body: ["op": "undo"],
                key: "events:undo:\(stamp)",
                applyLocal: {
                    var document = self.eventDocument
                    guard EventLayout.undo(&document) else { return false }
                    self.eventDocument = document
                    self.scheduleArrange()
                    return true
                }
            ) {
                adoptEvents(data)
            }
            return
        }
        var document = eventDocument
        guard EventLayout.undo(&document) else { return }
        await saveEvents(document)
    }

    func createAlbum(named name: String) async -> String? {
        if pairedMac != nil {
            let stamp = OfflineEditQueue.nowMs()
            var created: String?
            if let data = await deliverOrganize(
                path: "/v1/albums",
                body: ["op": "create", "name": name],
                key: "albums:create:\(stamp):\(name)",
                applyLocal: {
                    var book = self.albumBook
                    guard let id = AlbumEdits.create(&book, name: name) else { return false }
                    self.albumBook = book
                    created = id
                    return true
                }
            ) {
                albumBook = OrganizeStore.decodeAlbums(data)
                return albumBook.albums.last?.id
            }
            return created
        }
        var book = albumBook
        guard let id = AlbumEdits.create(&book, name: name) else { return nil }
        guard await saveAlbums(book) else { return nil }
        return id
    }

    func renameAlbum(_ id: String, name: String) async {
        if pairedMac != nil {
            if let data = await deliverOrganize(
                path: "/v1/albums",
                body: ["op": "rename", "id": id, "name": name],
                key: "albums:rename:\(id)",
                applyLocal: {
                    var book = self.albumBook
                    guard AlbumEdits.rename(&book, id: id, name: name) else { return false }
                    self.albumBook = book
                    return true
                }
            ) {
                albumBook = OrganizeStore.decodeAlbums(data)
            }
            return
        }
        var book = albumBook
        guard AlbumEdits.rename(&book, id: id, name: name) else { return }
        await saveAlbums(book)
    }

    func deleteAlbum(_ id: String) async {
        if pairedMac != nil {
            if let data = await deliverOrganize(
                path: "/v1/albums",
                body: ["op": "delete", "id": id],
                key: "albums:delete:\(id)",
                applyLocal: {
                    var book = self.albumBook
                    AlbumEdits.delete(&book, id: id)
                    self.albumBook = book
                    if self.albumID == id { self.albumID = nil }
                    return true
                }
            ) {
                albumBook = OrganizeStore.decodeAlbums(data)
                if albumID == id { albumID = nil }
            }
            return
        }
        var book = albumBook
        AlbumEdits.delete(&book, id: id)
        if await saveAlbums(book), albumID == id { albumID = nil }
    }

    func addToAlbum(_ id: String, paths: [String]) async {
        if pairedMac != nil {
            if let data = await deliverOrganize(
                path: "/v1/albums",
                body: ["op": "add", "id": id, "paths": paths],
                key: "albums:add:\(id)",
                applyLocal: {
                    var book = self.albumBook
                    guard AlbumEdits.add(&book, id: id, paths: paths) else { return false }
                    self.albumBook = book
                    return true
                }
            ) {
                albumBook = OrganizeStore.decodeAlbums(data)
            }
            return
        }
        var book = albumBook
        guard AlbumEdits.add(&book, id: id, paths: paths) else { return }
        await saveAlbums(book)
    }

    func removeFromAlbum(_ id: String, paths: [String]) async {
        if pairedMac != nil {
            if let data = await deliverOrganize(
                path: "/v1/albums",
                body: ["op": "remove", "id": id, "paths": paths],
                key: "albums:remove:\(id)",
                applyLocal: {
                    var book = self.albumBook
                    guard AlbumEdits.remove(&book, id: id, paths: paths) else { return false }
                    self.albumBook = book
                    return true
                }
            ) {
                albumBook = OrganizeStore.decodeAlbums(data)
            }
            return
        }
        var book = albumBook
        guard AlbumEdits.remove(&book, id: id, paths: paths) else { return }
        await saveAlbums(book)
    }

    func setAlbumCover(_ id: String, path: String) async {
        if pairedMac != nil {
            if let data = await deliverOrganize(
                path: "/v1/albums",
                body: ["op": "cover", "id": id, "path": path],
                key: "albums:cover:\(id)",
                applyLocal: {
                    var book = self.albumBook
                    guard AlbumEdits.cover(&book, id: id, path: path) else { return false }
                    self.albumBook = book
                    return true
                }
            ) {
                albumBook = OrganizeStore.decodeAlbums(data)
            }
            return
        }
        var book = albumBook
        guard AlbumEdits.cover(&book, id: id, path: path) else { return }
        await saveAlbums(book)
    }

    func importPhotosLibrary(from package: URL) async {
        let origin = package.path
        let found = await Task.detached { PhotosLibraryAlbums.read(package: package) }.value
        if found.skipped {
            status = "This Photos library was left unread. \(found.reason)"
            return
        }
        var book = albumBook
        AlbumEdits.storeImported(&book, source: "photos-library", origin: origin, albums: found.albums)
        if await saveAlbums(book) {
            status = found.albums.isEmpty
                ? "No albums were listed in that Photos library."
                : "Imported \(found.albums.count) albums. The Photos library stays as it was."
        }
    }

    func importTakeout(from root: URL) async {
        let origin = root.path
        let found = await Task.detached { TakeoutAlbums.read(root: root) }.value
        if pairedMac != nil {
            guard let data = await postOrganize("/v1/albums", ["op": "import", "kind": "takeout", "from": origin]) else {
                status = "Albumen could not read that album export."
                return
            }
            albumBook = OrganizeStore.decodeAlbums(data)
            return
        }
        var book = albumBook
        AlbumEdits.storeImported(&book, source: "takeout", origin: origin, albums: found)
        if await saveAlbums(book) {
            status = found.isEmpty ? "No albums with a title were in that folder." : "Imported \(found.count) albums. The folder stays as it was."
        }
    }

    func createSmartAlbum(name: String, matchAll: Bool, rules: [SmartRule]) async {
        let payload: [String: Any] = [
            "op": "create",
            "name": name,
            "match": matchAll ? "all" : "any",
            "rules": rules.map { rule in
                [
                    "field": rule.field,
                    "cmp": rule.cmp,
                    "value": rule.value,
                    "from": rule.from,
                    "to": rule.to,
                ]
            },
        ]
        if pairedMac != nil {
            let stamp = OfflineEditQueue.nowMs()
            if let data = await deliverOrganize(
                path: "/v1/smart-albums",
                body: payload,
                key: "smart:create:\(stamp)",
                applyLocal: {
                    var book = self.smartBook
                    guard let id = SmartRules.create(&book, name: name, matchAll: matchAll, rules: rules) else { return false }
                    self.smartBook = book
                    self.showSmartAlbum(id)
                    return true
                }
            ) {
                smartBook = OrganizeStore.decodeSmart(data)
                if let id = smartBook.albums.last?.id { showSmartAlbum(id) }
            }
            return
        }
        var book = smartBook
        guard let id = SmartRules.create(&book, name: name, matchAll: matchAll, rules: rules) else { return }
        if await saveSmart(book) { showSmartAlbum(id) }
    }

    func deleteSmartAlbum(_ id: String) async {
        if pairedMac != nil {
            if let data = await deliverOrganize(
                path: "/v1/smart-albums",
                body: ["op": "delete", "id": id],
                key: "smart:delete:\(id)",
                applyLocal: {
                    var book = self.smartBook
                    SmartRules.delete(&book, id: id)
                    self.smartBook = book
                    if self.smartAlbumID == id { self.smartAlbumID = nil }
                    return true
                }
            ) {
                smartBook = OrganizeStore.decodeSmart(data)
                if smartAlbumID == id { smartAlbumID = nil }
            }
            return
        }
        var book = smartBook
        SmartRules.delete(&book, id: id)
        if await saveSmart(book), smartAlbumID == id { smartAlbumID = nil }
    }

    private func scheduleArrange() {
        arrangeGeneration += 1
        let generation = arrangeGeneration
        let photos = catalog.photos
        let document = eventDocument
        guard !document.ops.isEmpty else {
            arrangedEvents = []
            return
        }
        Task.detached(priority: .userInitiated) {
            let events = EventLayout.apply(photos: photos, document: document)
            await MainActor.run {
                guard generation == self.arrangeGeneration else { return }
                self.arrangedEvents = events
                if let open = self.openDay, !self.dayStillShown(open, arranged: events) {
                    self.openDay = nil
                }
            }
        }
    }


    /// A day stays open while it is still in the library on screen, from the Mac or this iPhone.
    private func dayStillShown(_ open: String, arranged: [LibraryEvent]) -> Bool {
        if arranged.contains(where: { $0.id == open || $0.day == open }) { return true }
        if events.contains(where: { $0.id == open || $0.day == open }) { return true }
        if catalog.events.contains(where: { $0.id == open || $0.day == open }) { return true }
        if catalog.byDay[open] != nil { return true }
        if catalog.photos.contains(where: { $0.day == open }) { return true }
        if phonePhotos.contains(where: { $0.day == open }) { return true }
        return false
    }

    private func scheduleSmart() {
        smartGeneration += 1
        let generation = smartGeneration
        guard let id = smartAlbumID, let album = smartBook.albums.first(where: { $0.id == id }) else {
            smartMatches = []
            return
        }
        if let paired = pairedMac {
            let albumID = album.id
            Task {
                let data = await Self.fetchBody(
                    RemoteLibraryRequest.smartMatches(base: paired.baseURL, token: paired.token, id: albumID)
                )
                let hits = Self.matchIDs(data)
                guard generation == self.smartGeneration else { return }
                self.smartMatches = hits
                self.collectionRevision += 1
            }
            return
        }
        let photos = macBase.photos
        let marks = annotations
        let clusters = peopleClusters
        #if os(macOS)
        let binary = Bundle.main.url(forAuxiliaryExecutable: "albumen-mcp")?.path
        let libraryPath = localLibraryPath()
        let home = (try? AlbumenDataFolder.root())?.path
        #else
        let binary: String? = nil
        let libraryPath = ""
        let home: String? = nil
        #endif
        Task.detached(priority: .userInitiated) {
            var people: [String: String] = [:]
            for cluster in clusters where !cluster.name.isEmpty {
                for member in cluster.members {
                    if let existing = people[member], !existing.isEmpty {
                        people[member] = existing + "\n" + cluster.name
                    } else {
                        people[member] = cluster.name
                    }
                }
            }
            let semantic = SemanticQuery.groups(
                binary: binary,
                libraryPath: libraryPath,
                home: home,
                rules: album.rules
            )
            let facts = photos.map { photo in
                let mark = marks[photo.id]
                let media = photo.mediaTypes.joined(separator: " ")
                return SmartFact(
                    id: photo.id,
                    kind: photo.kind,
                    media: media,
                    day: photo.day,
                    place: photo.placeName ?? "",
                    people: people[photo.id] ?? "",
                    text: "\(photo.name) \(photo.id)",
                    rating: mark?.rating ?? 0,
                    favorite: mark?.favorite == true,
                    flagged: mark?.flagged == true
                )
            }
            let hits = SmartRules.matching(facts, album: album, semantic: semantic).map { photos[$0].id }
            await MainActor.run {
                guard generation == self.smartGeneration else { return }
                self.smartMatches = hits
                self.collectionRevision += 1
            }
        }
    }

    private func adoptEvents(_ data: Data) {
        organizeGeneration += 1
        eventDocument = OrganizeStore.decodeEvents(data)
        scheduleArrange()
    }

    private func saveEvents(_ document: EventDocument) async {
        organizeGeneration += 1
        let generation = organizeGeneration
        let libraryPath = localLibraryPath()
        guard !libraryPath.isEmpty else { return }
        let saved = await Task.detached { () -> Bool in
            guard let root = try? AlbumenDataFolder.root() else { return false }
            do {
                try OrganizeStore.saveEvents(document, dataRoot: root, libraryPath: libraryPath)
                return true
            } catch {
                return false
            }
        }.value
        guard generation == organizeGeneration else { return }
        if saved {
            eventDocument = document
            scheduleArrange()
        } else {
            status = "Albumen could not save that event edit in its data folder."
        }
    }

    private func saveAlbums(_ book: AlbumBook) async -> Bool {
        organizeGeneration += 1
        let generation = organizeGeneration
        let libraryPath = localLibraryPath()
        guard !libraryPath.isEmpty else { return false }
        let saved = await Task.detached { () -> Bool in
            guard let root = try? AlbumenDataFolder.root() else { return false }
            return (try? OrganizeStore.saveAlbums(book, dataRoot: root, libraryPath: libraryPath)) != nil
        }.value
        guard generation == organizeGeneration else { return false }
        if saved {
            albumBook = book
        } else {
            status = "Albumen could not save that album in its data folder."
        }
        return saved
    }

    private func saveSmart(_ book: SmartBook) async -> Bool {
        organizeGeneration += 1
        let generation = organizeGeneration
        let libraryPath = localLibraryPath()
        guard !libraryPath.isEmpty else { return false }
        let saved = await Task.detached { () -> Bool in
            guard let root = try? AlbumenDataFolder.root() else { return false }
            return (try? OrganizeStore.saveSmart(book, dataRoot: root, libraryPath: libraryPath)) != nil
        }.value
        guard generation == organizeGeneration else { return false }
        if saved {
            smartBook = book
            scheduleSmart()
        } else {
            status = "Albumen could not save that smart album in its data folder."
        }
        return saved
    }

    private func postOrganize(_ path: String, _ body: [String: Any]) async -> Data? {
        organizeGeneration += 1
        guard let paired = pairedMac,
              let request = RemoteLibraryRequest.postJSON(
                base: paired.baseURL,
                token: paired.token,
                path: path,
                body: body
              )
        else { return nil }
        guard let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200
        else { return nil }
        return data
    }

    private func localLibraryPath() -> String {
        #if os(macOS)
        if let libraryURL { return libraryURL.path }
        #endif
        if !session.libraryPath.isEmpty { return session.libraryPath }
        return ""
    }

    private static func matchIDs(_ data: Data?) -> [String] {
        guard let data,
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rows = object["matches"] as? [String]
        else { return [] }
        return rows
    }

    private static func fetchBody(_ request: URLRequest?) async -> Data? {
        guard let request else { return nil }
        guard let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200
        else { return nil }
        return data
    }

    // MARK: This iPhone's own photos, in the same view

    var hasPhonePhotos: Bool { !phonePhotos.isEmpty }

    /// Every photo this iPhone itself lists, before the merged library view drops copies the
    /// Mac already indexes. Filled even while the saved library is still a summary.
    var localPhonePhotos: [LibraryPhoto] { phonePhotos }
    var phoneAccess: PhoneAccess { backup.access }

    private func withPhone(_ base: LibraryCatalogSnapshot, detail: LibraryDetail) -> LibraryCatalogSnapshot {
        guard !phonePhotos.isEmpty, !browsingPhonePhotos else { return base }
        // A photo already in the Mac archive stays as the Mac copy. The phone copy stays in phonePhotos for Source.
        let shown = CatalogMerge.phoneCopiesNotInArchive(phonePhotos, statuses: backup.statuses, shownByMac: phoneShownByMac)
        return CatalogMerge.adding(shown, to: base, detail: detail)
    }

    func setPhoneAccess(_ access: PhoneAccess) {
        backup.set(access: access)
    }

    func setPhonePhotos(_ photos: [LibraryPhoto]) {
        guard !browsingPhonePhotos else { return }
        phonePhotos = photos
        catalog = withPhone(macBase, detail: detail)
        catalogRevision += 1
        backup.set(showsBadges: !photos.isEmpty)
        recountBackup()
        scheduleArrange()
    }

    /// Phone photo ids the Mac's library index holds. Nil until the phone has said.
    private var phoneShownByMac: Set<String>?

    func setPhoneShownByMac(_ ids: Set<String>) {
        guard ids != phoneShownByMac else { return }
        phoneShownByMac = ids
        if !phonePhotos.isEmpty, !browsingPhonePhotos {
            catalog = withPhone(macBase, detail: detail)
            catalogRevision += 1
            scheduleArrange()
        }
    }

    func setPhoneStatuses(_ statuses: [String: BackupStatus]) {
        backup.set(statuses: statuses, counts: counts(for: statuses))
        if !phonePhotos.isEmpty, !browsingPhonePhotos {
            catalog = withPhone(macBase, detail: detail)
            catalogRevision += 1
            scheduleArrange()
        }
        if backupFilter != nil {
            backupCache = nil
            objectWillChange.send()
        }
    }

    func setBackupNote(_ text: String) {
        backup.set(note: text)
    }

    func setIndexProgress(_ progress: FingerprintProgress?) {
        backup.set(index: progress)
    }

    private func macOnlyCount() -> Int {
        if detail == .full { return macBase.photos.count }
        return macBase.events.reduce(0) { $0 + ($1.summaryCount ?? $1.photos.count) }
    }

    private func counts(for statuses: [String: BackupStatus]) -> BackupCounts {
        BackupCounts.make(phone: phonePhotos.map { statuses[$0.id] ?? .checking }, onMacOnly: macOnlyCount())
    }

    private func recountBackup() {
        guard !phonePhotos.isEmpty else {
            backup.set(counts: BackupCounts())
            return
        }
        backup.set(counts: counts(for: backup.statuses))
    }

    private func endPhoneMerge() {
        phonePhotos = []
        backupFilter = nil
        backupCache = nil
        backup.clear()
    }

    /// Items with one status, for the filter chips. The result is kept until the library or a status changes.
    func photos(withStatus status: BackupStatus) -> [LibraryPhoto] {
        let key = "\(status.rawValue)|\(catalogRevision)|\(backup.revision)"
        if let backupCache, backupCache.key == key { return backupCache.photos }
        let found: [LibraryPhoto]
        if status == .onMacOnly {
            found = catalog.photos.filter { $0.assetLocalID == nil }
        } else {
            found = phonePhotos.filter { (backup.statuses[$0.id] ?? .checking) == status }
        }
        backupCache = (key, found)
        return found
    }

    func toggleBackupFilter(_ status: BackupStatus) {
        backupFilter = backupFilter == status ? nil : status
        if backupFilter != nil {
            section = .photos
            openDay = nil
            viewer = nil
            showingPlaces = false
            showingPeople = false
        }
    }

    func disconnectMac() {
        remoteGeneration += 1
        loadPending = false
        pairedMac = nil
        remoteSeen = -1
        latestCatalog = ""
        thumbs.clearRemote()
        endPhoneMerge()
        storeCatalog(.empty)
        annotations = [:]
        eventDocument = .empty
        arrangedEvents = []
        albumBook = .empty
        smartBook = .empty
        smartMatches = []
        clearCollection()
        sourceLabel = ""
        macUnreachable = false
        macNeedsPairing = false
        connectionPill = ""
        linkState = .localPhotos
        browsingPhonePhotos = true
        viewingPaused = false
        openDay = nil
        viewer = nil
        busy = false
        session = LibrarySession(libraryPath: "")
        if let root = try? AlbumenDataFolder.root() {
            LibrarySnapshotStore.remove(directory: root)
            SavedEventsStore.remove(directory: root)
            OfflineEditQueue.remove(directory: root)
        }
        status = "Choose a folder of photos. Albumen only reads it."
    }

    private func showViewerOff() {
        loadPending = false
        busy = false
        macUnreachable = false
        macNeedsPairing = false
        viewingPaused = true
        status = RoleGate.viewerOff
    }

    private func noteUnreachable() {
        loadPending = false
        busy = false
        macNeedsPairing = false
        viewingPaused = false
        reach.hostName = libraryHostName
        let step = reach.unreachable()
        lastConnectionRequest = .unreachable
        applyReach(step)
        if macBase.photos.isEmpty && macBase.events.isEmpty {
            status = ConnectionCopy.looking(libraryHostName)
        } else {
            status = MacLibraryStatus.saved(libraryName: sourceLabel, photoCount: macBase.photos.count)
        }
    }

    private func noteNeedsPairing() {
        loadPending = false
        busy = false
        macNeedsPairing = true
        viewingPaused = false
        reach.hostName = libraryHostName
        lastConnectionRequest = .rejected
        applyReach(reach.unauthorized())
        status = ConnectionCopy.pairing(libraryHostName)
    }

    func show(assets: [LibraryPhoto], label: String) {
        remoteGeneration += 1
        loadPending = false
        pairedMac = nil
        thumbs.clearRemote()
        macUnreachable = false
        macNeedsPairing = false
        connectionPill = ""
        linkState = .localPhotos
        browsingPhonePhotos = true
        endPhoneMerge()
        storeCatalog(LibraryCatalogBuilder.snapshot(of: assets))
        sourceLabel = label
        let count = catalog.photos.count
        let noun = count == 1 ? "photo" : "photos"
        status = count == 0 ? "No photos to show." : "\(count) \(noun). Read only."
        openDay = nil
        viewer = nil
    }

    func refreshPreviewCacheSize() {
        guard let directory = try? AlbumenDataFolder.cachesDirectory() else { return }
        let cache = ThumbnailDiskCache.load(directory: directory)
        previewSync.refreshUsage()
        savedPreviewBytes = Int(previewSync.savedBytes) + cache.totalBytes
        cachedOriginals = cache.originalIDs()
    }

    private func applyReach(_ step: ReconnectStep) {
        if step.presence == .online, linkState != .online {
            previewSync.nudge()
            syncPendingDeviceRoles()
        }
        linkState = step.presence
        connectionPill = step.pill
        macUnreachable = step.showsBlockingError
    }

    private func rememberHost(_ hostID: String) {
        guard var current = pairedMac, !hostID.isEmpty, current.hostID != hostID else { return }
        current.hostID = hostID
        pairedMac = current
        if let root = try? AlbumenDataFolder.root() {
            try? PairingStore.save(current, directory: root)
        }
        startPreviewSync()
    }

    private func applyMarkLocal(path: String, favorite: Bool?, rating: Int?, flagged: Bool?) {
        var mark = annotations[path] ?? .empty
        if let favorite { mark.favorite = favorite }
        if let rating { mark.rating = rating }
        if let flagged { mark.flagged = flagged }
        annotations[path] = mark
        marksRevision += 1
    }

    private func editsDirectory() -> URL? {
        try? AlbumenDataFolder.root()
    }

    private func loadQueue() -> OfflineEditQueue {
        guard let root = editsDirectory() else { return OfflineEditQueue() }
        return OfflineEditQueue.load(directory: root)
    }

    private func storeQueue(_ queue: OfflineEditQueue) {
        guard let root = editsDirectory() else { return }
        try? queue.save(directory: root)
    }

    private func enqueue(_ edit: OfflineEdit) {
        var queue = loadQueue()
        queue.enqueue(edit)
        storeQueue(queue)
    }

    private func acknowledge(_ id: String) {
        var queue = loadQueue()
        queue.acknowledge(id)
        storeQueue(queue)
    }

    private func kind(for path: String) -> String {
        if path.contains("smart") { return "smart-albums" }
        if path.contains("album") { return "albums" }
        if path.contains("annotation") { return "annotation" }
        return "events"
    }

    private func deliverOrganize(
        path: String,
        body: [String: Any],
        key: String,
        applyLocal: () -> Bool
    ) async -> Data? {
        let kind = kind(for: path)
        if linkState != .showingCache, let data = await postOrganize(path, body) {
            acknowledge(OfflineEdit(kind: kind, key: key, route: path, body: "", updatedAtMs: 0).id)
            return data
        }
        enqueue(
            OfflineEdit(
                kind: kind,
                key: key,
                route: path,
                body: OfflineEdit.jsonText(body),
                updatedAtMs: OfflineEditQueue.nowMs()
            )
        )
        _ = applyLocal()
        if linkState == .online || linkState == .connecting {
            noteUnreachable()
        }
        status = ConnectionCopy.editSaved(libraryHostName)
        return nil
    }

    private func flushQueuedEdits() async {
        guard let paired = pairedMac else { return }
        var queue = loadQueue()
        var remote: [String: Int64] = [:]
        for (path, mark) in annotations {
            if let ms = OfflineEditQueue.millis(fromISO: mark.updated) {
                remote[path] = ms
            }
        }
        let plan = queue.plan(remoteUpdatedMs: remote)
        for id in plan.dropIDs {
            queue.acknowledge(id)
        }
        for edit in plan.send {
            let sent = await send(edit, paired: paired)
            if sent {
                queue.acknowledge(edit.id)
            }
        }
        storeQueue(queue)
    }

    private func send(_ edit: OfflineEdit, paired: PairedMac) async -> Bool {
        let object = OfflineEdit.object(from: edit.body)
        guard let request = RemoteLibraryRequest.postJSON(
            base: paired.baseURL,
            token: paired.token,
            path: edit.route,
            body: object
        ) else { return false }
        guard let (_, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200
        else { return false }
        return true
    }

    private func reapplyQueuedAnnotations() {
        for edit in loadQueue().pending() where edit.kind == "annotation" {
            let remote = annotations[edit.key].flatMap { OfflineEditQueue.millis(fromISO: $0.updated) }
            if let remote, edit.updatedAtMs < remote { continue }
            let object = OfflineEdit.object(from: edit.body)
            applyMarkLocal(
                path: edit.key,
                favorite: object["favorite"] as? Bool,
                rating: intValue(object["rating"]),
                flagged: object["flagged"] as? Bool
            )
        }
    }

    private func replayQueuedOrganize() {
        for edit in loadQueue().pending() where edit.kind != "annotation" {
            replay(edit)
        }
    }

    private func replay(_ edit: OfflineEdit) {
        let body = OfflineEdit.object(from: edit.body)
        let op = body["op"] as? String ?? ""
        if edit.route == "/v1/events" {
            var document = eventDocument
            switch op {
            case "merge":
                let ids = stringList(body["sources"])
                _ = EventLayout.merge(&document, sources: ids)
            case "split":
                _ = EventLayout.split(&document, from: body["from"] as? String ?? "", at: body["at"] as? String ?? "")
            case "rename":
                _ = EventLayout.rename(&document, id: body["id"] as? String ?? "", title: body["title"] as? String ?? "")
            case "move":
                _ = EventLayout.move(&document, paths: stringList(body["paths"]), to: body["to"] as? String ?? "")
            case "order":
                _ = EventLayout.order(&document, ids: stringList(body["ids"]))
            case "undo":
                _ = EventLayout.undo(&document)
            default:
                return
            }
            eventDocument = document
            scheduleArrange()
            return
        }
        if edit.route == "/v1/albums" {
            var book = albumBook
            switch op {
            case "create":
                _ = AlbumEdits.create(&book, name: body["name"] as? String ?? "")
            case "rename":
                _ = AlbumEdits.rename(&book, id: body["id"] as? String ?? "", name: body["name"] as? String ?? "")
            case "delete":
                AlbumEdits.delete(&book, id: body["id"] as? String ?? "")
            case "add":
                _ = AlbumEdits.add(&book, id: body["id"] as? String ?? "", paths: stringList(body["paths"]))
            case "remove":
                _ = AlbumEdits.remove(&book, id: body["id"] as? String ?? "", paths: stringList(body["paths"]))
            case "cover":
                _ = AlbumEdits.cover(&book, id: body["id"] as? String ?? "", path: body["path"] as? String ?? "")
            default:
                return
            }
            albumBook = book
            return
        }
        if edit.route == "/v1/smart-albums" {
            var book = smartBook
            if op == "delete" {
                SmartRules.delete(&book, id: body["id"] as? String ?? "")
            } else if op == "create" {
                let matchAll = (body["match"] as? String) != "any"
                _ = SmartRules.create(
                    &book,
                    name: body["name"] as? String ?? "",
                    matchAll: matchAll,
                    rules: ruleList(body["rules"])
                )
            } else {
                return
            }
            smartBook = book
            scheduleSmart()
        }
    }

    private func ruleList(_ value: Any?) -> [SmartRule] {
        guard let rows = value as? [Any] else { return [] }
        return rows.compactMap { row in
            guard let item = row as? [String: Any] else { return nil }
            return SmartRule(
                field: item["field"] as? String ?? "",
                cmp: item["cmp"] as? String ?? "",
                value: item["value"] as? String ?? "",
                from: item["from"] as? String ?? "",
                to: item["to"] as? String ?? ""
            )
        }
    }

    private func archiveLibrary(_ paired: PairedMac) async {
        guard !latestCatalog.isEmpty, let root = try? AlbumenDataFolder.root() else { return }
        async let events = Self.fetchBody(RemoteLibraryRequest.events(base: paired.baseURL, token: paired.token))
        async let albums = Self.fetchBody(RemoteLibraryRequest.albums(base: paired.baseURL, token: paired.token))
        async let smart = Self.fetchBody(RemoteLibraryRequest.smartAlbums(base: paired.baseURL, token: paired.token))
        async let people = Self.fetchBody(RemoteLibraryRequest.people(base: paired.baseURL, token: paired.token, summary: true))
        async let marks = Self.fetchBody(RemoteLibraryRequest.annotations(base: paired.baseURL, token: paired.token))
        async let transcriptData = Self.fetchBody(RemoteLibraryRequest.transcripts(base: paired.baseURL, token: paired.token))
        let loaded = await (events, albums, smart, Data?.none, people, marks, transcriptData)
        let current = pairedMac ?? paired
        let catalogText = latestCatalog
        let savedAtMs = OfflineEditQueue.nowMs()
        let shown = macBase
        await Task.detached(priority: .utility) {
            try? SavedEventsStore.save(
                SavedEventsSummary.make(libraryName: current.libraryName, catalog: shown),
                directory: root
            )
            func text(_ data: Data?) -> String {
                guard let data else { return "" }
                return String(data: data, encoding: .utf8) ?? ""
            }
            let snapshot = SavedLibrarySnapshot(
                savedAtMs: savedAtMs,
                libraryName: current.libraryName,
                deviceID: current.deviceID,
                hostID: current.hostID,
                baseURL: current.baseURL,
                catalog: catalogText,
                events: text(loaded.0),
                albums: text(loaded.1),
                smartAlbums: text(loaded.2),
                places: text(loaded.3),
                people: text(loaded.4),
                annotations: text(loaded.5),
                transcripts: text(loaded.6)
            )
            try? LibrarySnapshotStore.save(snapshot, directory: root)
        }.value
    }

    private func intValue(_ value: Any?) -> Int? {
        if let number = value as? Int { return number }
        if let number = value as? NSNumber, !(value is Bool) { return number.intValue }
        return nil
    }

    private func stringList(_ value: Any?) -> [String] {
        if let list = value as? [String] { return list }
        if let list = value as? [Any] { return list.compactMap { $0 as? String } }
        return []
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

/// The MCP server and the scan child. Quit stops them. The last window
/// closes the app only when the library connection is set to stop with it.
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

/// Photos still to read for people and pets. Cluster changes go through
/// `PeopleCatalog`, so a rename or merge is applied on the same serial turn
/// as a batch save.
final class PeopleIndexState: Sendable {
    let pending: [(String, URL)]
    private let catalog: PeopleCatalog

    private init(pending: [(String, URL)], catalog: PeopleCatalog) {
        self.pending = pending
        self.catalog = catalog
    }

    static func make(photos: [LibraryPhoto], catalog: PeopleCatalog) async -> PeopleIndexState {
        let processed = await catalog.snapshot().file.processed
        let pending = await Task.detached(priority: .utility) { () -> [(String, URL)] in
            // Saved ids come back as bridged strings, which hash and compare slowly.
            // Copy them into native Swift strings once.
            var done = Set<String>(minimumCapacity: processed.count)
            for id in processed {
                done.insert(String(decoding: id.utf8, as: UTF8.self))
            }
            var pending: [(String, URL)] = []
            for photo in photos where !done.contains(photo.id) {
                if let url = photo.fileURL {
                    pending.append((photo.id, url))
                }
            }
            return pending
        }.value
        return PeopleIndexState(pending: pending, catalog: catalog)
    }

    func absorb(_ faces: [FaceEmbedding], batch: [String]) async -> PeopleCatalog.Snapshot {
        await catalog.absorb(faces, batch: batch, forceSave: false)
    }

    func finish() async -> PeopleCatalog.Snapshot {
        await catalog.finish()
    }
}

enum SameText {
    /// Byte equality without Unicode normalization, so a 76 MB catalog compares in milliseconds.
    static func bytes(_ left: String, _ right: String) -> Bool {
        var a = left
        var b = right
        a.makeContiguousUTF8()
        b.makeContiguousUTF8()
        guard a.utf8.count == b.utf8.count else { return false }
        return a.withUTF8 { x in
            b.withUTF8 { y in
                guard let px = x.baseAddress, let py = y.baseAddress else { return x.count == y.count }
                return memcmp(px, py, x.count) == 0
            }
        }
    }
}

/// The pins on screen. A request for a new region replaces the one before it,
/// waits a moment so a fling does not ask for every frame, and never blocks
/// the main thread.
@MainActor
final class PlacePins: ObservableObject {
    @Published private(set) var clusters: [PlaceCluster] = []
    @Published private(set) var message = ""
    @Published private(set) var loaded = false
    var provider: ((MapRegion) async -> PlacePage?)?
    private var pending: Task<Void, Never>?
    private var last: MapRegion?

    func update(_ region: MapRegion) {
        last = region
        pending?.cancel()
        pending = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 150_000_000)
            guard !Task.isCancelled, let self, let provider = self.provider else { return }
            let page = await provider(region)
            guard !Task.isCancelled else { return }
            if let page {
                self.clusters = page.clusters
                self.message = page.total == 0 ? PlaceCopy.none : ""
                self.loaded = true
            } else {
                self.message = PlaceCopy.macUnreachable
            }
        }
    }

    func refresh() {
        if let last { update(last) }
    }

    func setMessage(_ text: String) {
        message = text
    }
}

extension LibraryModel {
    /// Send roles this phone saved while its Mac was away.
    func syncPendingDeviceRoles() {
        #if !os(macOS)
        guard let paired = pairedDevice,
              let directory = try? AlbumenDataFolder.root()
        else { return }
        let edits = PendingRoleEdits.load(directory: directory)
        guard !edits.isEmpty else { return }
        let base = paired.baseURL
        let token = paired.token
        Task {
            var remaining: [PendingRoleEdit] = []
            for edit in edits {
                guard DeviceRoleTarget.isReal(edit.targetID) else { continue }
                let profile = DeviceProfile(
                    id: edit.targetID,
                    deviceName: edit.deviceName,
                    deviceType: edit.deviceType,
                    roles: edit.roles,
                    archiveDirectory: nil,
                    sourceDirectory: nil,
                    viewerLibrary: nil
                )
                guard let request = RemoteLibraryRequest.updateDevice(
                    base: base,
                    token: token,
                    profile: profile,
                    includeIdentity: false,
                    baseVersion: edit.baseVersion
                ) else {
                    remaining.append(edit)
                    continue
                }
                guard let (_, response) = try? await URLSession.shared.data(for: request),
                      let http = response as? HTTPURLResponse
                else {
                    remaining.append(edit)
                    continue
                }
                // 409: a newer edit won. Drop the stale one rather than overwrite.
                if http.statusCode != 200 && http.statusCode != 409 {
                    remaining.append(edit)
                }
            }
            try? PendingRoleEdits.save(remaining, directory: directory)
        }
        #endif
    }
}
