// SPDX-License-Identifier: Apache-2.0

import SwiftUI
import AVFoundation
import AVKit
#if canImport(SceneKit)
import SceneKit
#endif
#if canImport(MapKit)
import MapKit
#endif
#if os(macOS)
import AppKit
import CoreImage
import Darwin
#else
import UIKit
#endif

extension View {
    /// A Mac window needs a floor so its panels stay readable. A phone sheet must instead take exactly
    /// the width of the screen, so this does nothing on iOS.
    @ViewBuilder
    func desktopMinSize(width: CGFloat? = nil, height: CGFloat? = nil) -> some View {
        #if os(macOS)
        frame(minWidth: width, minHeight: height)
        #else
        self
        #endif
    }
}

/// Reports the width the scrolling content really has, so tiles are sized from it without a GeometryReader around the scroll view.
struct PhoneWidthKey: PreferenceKey {
    static var defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
}

struct PhoneWidthProbe: View {
    var body: some View {
        Color.clear
            .frame(height: 0)
            .background(GeometryReader { geo in
                Color.clear.preference(key: PhoneWidthKey.self, value: geo.size.width)
            })
    }
}

enum AlbumenTheme {
    static let canvas = Color(red: 0.08, green: 0.09, blue: 0.11)
    static let sidebar = Color(red: 0.12, green: 0.13, blue: 0.15)
    static let ink = Color(red: 0.91, green: 0.92, blue: 0.94)
    static let mute = Color(red: 0.62, green: 0.65, blue: 0.70)
    static let line = Color(red: 0.22, green: 0.24, blue: 0.28)
    static let select = Color(red: 0.28, green: 0.40, blue: 0.62)
}

enum PlatformImage {
    static func view(_ image: CGImage) -> Image {
        #if os(macOS)
        let size = NSSize(width: CGFloat(image.width), height: CGFloat(image.height))
        return Image(nsImage: NSImage(cgImage: image, size: size))
        #else
        return Image(uiImage: UIImage(cgImage: image))
        #endif
    }
}

struct LibraryScreen: View {
    @ObservedObject var model: LibraryModel
    #if os(macOS)
    private func noteOpenLibrary() {
        MacThumbnailSize.shared.noteLibrary(model.sourceLabel)
    }
    #endif
    @Environment(\.horizontalSizeClass) private var sizeClass
    let chooseFolder: () -> Void
    var chooseLibrary: (() -> Void)?
    var openMac: (() -> Void)? = nil
    var reconnectMac: (() -> Void)? = nil
    var connectMac: (() -> Void)? = nil
    /// Opens the pairing screen (scanner or paste link) so a paired iPhone can pair again.
    var pairAgain: (() -> Void)? = nil
    var unpairMac: (() -> Void)? = nil
    #if os(macOS)
    @State private var sidebarSelection = SidebarSelection()
    @State private var showSettings = false
    @ObservedObject private var folderAccess = MacFolderAccess.shared
    #endif
    @State private var showDevices = false
    @State private var showUploadQueueCheck = false
    @State private var shownPhotos: [LibraryPhoto] = []
    @State private var transcriptSnippets: [String: TranscriptMatchSnippet] = [:]
    @State private var shownEvents: [LibraryEvent] = []
    @State private var mediaExpanded = true
    @State private var albumsExpanded = true
    @State private var mediaSlug: String?
    @State private var mediaCounts: [String: Int] = [:]
    @State private var mediaMixed = false
    @State private var mediaShown: MediaShown?
    @State private var selectedEvents: Set<String> = []
    @State private var selectedPhotos: Set<String> = []
    @State private var renameTarget: String?
    @State private var renameText = ""
    @State private var showSmartEditor = false
    @State private var showAlbumList = false
    @State private var newAlbumName = ""
    @State private var pairAfterConnectionSheet = false
    @State private var showPhoneSettings = false
    /// iPhone selection mode, entered with the visible Select button.
    @State private var phoneSelecting = false
    @State private var showNewAlbumForSelection = false
    @State private var newAlbumForSelection = ""
    @State private var selectionMessage: String?
    #if os(macOS)
    @ObservedObject private var slideshowRequests = SlideshowRequest.shared
    #endif

    /// One sheet has to finish closing before iOS can present the pairing sheet.
    private var pairFromConnectionSheet: (() -> Void)? {
        guard let action = pairAgain ?? connectMac else { return nil }
        #if os(iOS)
        return {
            pairAfterConnectionSheet = true
            model.showConnectionDetail = false
            showPhoneSettings = false
        }
        #else
        return action
        #endif
    }

    private func openPairingAfterConnectionSheet() {
        guard pairAfterConnectionSheet else { return }
        pairAfterConnectionSheet = false
        (pairAgain ?? connectMac)?()
    }

    private var filterQuery: LibrarySearch.Query {
        LibrarySearch.Query(text: model.searchText, favoritesOnly: model.favoritesOnly)
    }

    private var gridBasePhotos: [LibraryPhoto] {
        LibraryGridPhotos.base(
            searchActive: filterQuery.isActive,
            searched: { shownPhotos },
            openDay: model.openDay,
            onDay: { model.photos(on: $0) },
            all: { model.photos }
        )
    }

    private var gridPhotos: [LibraryPhoto] {
        LibraryGridPhotos.choose(
            backup: { model.backupFilter.map { model.photos(withStatus: $0) } },
            base: { gridBasePhotos },
            people: model.peopleFilter?.members,
            places: model.placeIDs,
            mediaSlug: mediaSlug,
            media: { _, slug in
                // Filtered on a background task. The grid never walks the library.
                guard let shown = mediaShown, shown.slug == slug else { return [] }
                return shown.photos
            },
            collectionActive: collectionQuery.isActive,
            collection: { shownPhotos }
        )
    }

    private var collectionQuery: CollectionQuery {
        CollectionQuery(
            flaggedOnly: model.flaggedOnly,
            albumFilter: model.albumID != nil,
            albumMembers: model.selectedAlbum()?.members ?? [],
            smartFilter: model.smartAlbumID != nil,
            smartIDs: model.smartAlbumID == nil ? [] : model.smartMatches
        )
    }

    private var gridEvents: [LibraryEvent] {
        filterQuery.isActive ? shownEvents : model.events
    }

    private var favoriteIDs: Set<String> {
        Set(model.annotations.compactMap { path, mark in mark.favorite ? path : nil })
    }

    var body: some View {
        #if os(iOS)
        backupNoticeHostContent.backupQueueHost(model: model)
        #else
        backupNoticeHostContent
        .overlay { MacSlideshowOverlay() }
        .onAppear { noteOpenLibrary() }
        .onChange(of: model.sourceLabel) { _, _ in noteOpenLibrary() }
        .onChange(of: slideshowRequests.count) { _, _ in startSlideshow() }
        .onChange(of: model.selectedLibrary) { _, url in MacSlideshow.shared.noteLibrary(url?.path) }
        #endif
    }

    private var backupNoticeHostContent: some View {
        Group {
            if sizeClass == .compact {
                compactBody
            } else {
                wideBody
            }
        }
        .background(AlbumenTheme.canvas)
        .preferredColorScheme(.dark)
        .task {
            #if os(macOS)
            if let root = try? AlbumenDataFolder.root() {
                model.fingerprints.start(directory: root)
            }
            #endif
        }
        #if os(iOS)
        .fullScreenCover(isPresented: Binding(
            get: { model.viewer != nil },
            set: { if !$0 { model.viewer = nil } }
        )) {
            PhotoViewer(model: model)
                .preferredColorScheme(.dark)
        }
        #else
        .overlay {
            if model.viewer != nil {
                PhotoViewer(model: model)
            }
        }
        #endif
        .safeAreaInset(edge: .top) {
            if sizeClass != .compact {
                VStack(spacing: 0) {
                    if !model.connectionPill.isEmpty {
                        connectionBanner
                    }
                    BackupSummaryBar(model: model, board: model.backup)
                }
            }
        }
        .sheet(isPresented: $model.showConnectionDetail, onDismiss: openPairingAfterConnectionSheet) {
            ConnectionDetailSheet(model: model, connectMac: pairFromConnectionSheet)
        }
        .sheet(isPresented: $showPhoneSettings, onDismiss: openPairingAfterConnectionSheet) {
            ConnectionDetailSheet(model: model, connectMac: pairFromConnectionSheet)
        }
        .task(id: filterToken) {
            await applyFilter()
        }
        .sheet(isPresented: $showSmartEditor) {
            SmartAlbumSheet(model: model)
        }
        .sheet(isPresented: Binding(
            get: { renameTarget != nil },
            set: { if !$0 { renameTarget = nil } }
        )) {
            renameSheet
        }
        .task {
            while !Task.isCancelled {
                await model.reloadMarks()
                await model.reloadOrganize()
                try? await Task.sleep(nanoseconds: 3_000_000_000)
            }
        }
        .onChange(of: model.showingPlaces) { _, show in
            #if os(macOS)
            if show {
                sidebarSelection.select(.places)
            }
            #endif
        }
        .sheet(isPresented: $showDevices) {
            DevicesRolesSheet(model: model)
        }
        .sheet(isPresented: $showUploadQueueCheck) {
            UploadQueueScreen(model: model)
        }
        .task {
            // Verification only: open one sheet when a launch asks for it.
            switch ProcessInfo.processInfo.environment["ALBUMEN_OPEN_SHEET"] {
            case "devices": showDevices = true
            case "pairing":
                #if os(macOS)
                sidebarSelection.select(.pair)
                #endif
            case "upload-queue":
                // Verification only: the real queue, opened directly.
                showUploadQueueCheck = true
            case "upload-queue-sample":
                // Verification only: show sample queue rows in memory. Nothing is saved.
                showUploadQueueCheck = true
                // Photos load after launch, so keep the sample in place for a short while.
                for _ in 0..<20 {
                    UploadQueueSample.apply(to: model)
                    try? await Task.sleep(nanoseconds: 500_000_000)
                }
            case "previews": model.showConnectionDetail = true
            default: break
            }
        }
        #if os(macOS)
        .sheet(isPresented: $showSettings) {
            LibrarySettingsSheet(model: model, chooseFolder: chooseFolder)
        }
        .onAppear {
            SettingsRequest.shared.open = { showSettings = true }
            if let root = try? AlbumenDataFolder.root() {
                WindowDismissal.save(dismissed: false, directory: root)
            }
        }
        #endif
        .task(id: model.catalogRevision) {
            if model.detail == .summary {
                mediaCounts = model.summaryMediaCounts
                mediaMixed = model.summaryMediaMixed
                return
            }
            let photos = model.catalog.photos
            let found = await Task.detached(priority: .userInitiated) {
                (MediaKind.counts(photos), MediaKind.isMixed(photos))
            }.value
            mediaCounts = found.0
            mediaMixed = found.1
        }
        .task(id: mediaToken) {
            await applyMediaFilter()
        }
        .onChange(of: model.peopleFilter?.id) { _, id in
            guard id != nil else { return }
            mediaSlug = nil
            #if os(macOS)
            sidebarSelection.select(.photos)
            #endif
        }
        .overlay {
            if model.viewingPaused {
                VStack(spacing: 12) {
                    Text("Viewer is off")
                        .font(.title3.weight(.semibold))
                        .foregroundStyle(AlbumenTheme.ink)
                    Text(RoleGate.viewerOff)
                        .multilineTextAlignment(.center)
                        .foregroundStyle(AlbumenTheme.mute)
                    Button("Devices & Roles") { showDevices = true }
                        .buttonStyle(.bordered)
                }
                .padding(28)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(AlbumenTheme.canvas)
            }
        }
    }

    private var wideBody: some View {
        HStack(spacing: 0) {
            sidebar
            Rectangle().fill(AlbumenTheme.line).frame(width: 1)
            detail
        }
    }

    /// The connection note. On a phone it sits under the title bar, so it never covers the toolbar.
    private var connectionBanner: some View {
        Button {
            model.showConnectionDetail = true
            model.refreshPreviewCacheSize()
        } label: {
            Text(model.connectionPill)
                .font(.caption)
                .foregroundStyle(AlbumenTheme.ink)
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(AlbumenTheme.line.opacity(0.85), in: Capsule())
        }
        .buttonStyle(.plain)
        .padding(.top, 8)
        .padding(.bottom, 2)
    }

    private var showsPhoneChrome: Bool {
        model.openDay == nil && model.peopleFilter == nil && model.placeIDs == nil
    }

    private func openLibraryHome() {
        model.showingPlaces = false
        model.showingPeople = false
        showAlbumList = false
        model.placeIDs = nil
        model.peopleFilter = nil
    }

    private func openPlaces() {
        model.showingPlaces = true
        model.showingPeople = false
        showAlbumList = false
    }

    private func openPeople() {
        model.peopleFilter = nil
        model.showingPeople = true
        model.showingPlaces = false
        showAlbumList = false
    }

    private func openAlbums() {
        showAlbumList = true
        model.showingPlaces = false
        model.showingPeople = false
    }

    private var phoneFilterIsActive: Bool {
        mediaSlug != nil || model.backupFilter != nil || model.favoritesOnly || model.flaggedOnly
    }

    private func showPhotos() {
        model.section = .photos
        model.openDay = nil
        model.showingPlaces = false
        model.showingPeople = false
        showAlbumList = false
    }

    private func clearPhoneFilters() {
        mediaSlug = nil
        model.backupFilter = nil
        model.favoritesOnly = false
        if model.flaggedOnly { model.clearCollection() }
    }

    /// One Filter menu holds favorites, media types and backup state, so the screen carries no chip rows.
    private var phoneFilterMenu: some View {
        let visible = MediaKind.order.filter { (mediaCounts[$0] ?? 0) > 0 }
        let counts = model.backup.counts
        let backupStates: [BackupStatus] = [.onlyOnPhone, .backedUp, .onMacOnly, .checking, .iCloudOnly]
        return Menu {
            Toggle(isOn: Binding(
                get: { model.favoritesOnly },
                set: { on in
                    model.favoritesOnly = on
                    if on { showPhotos() }
                }
            )) {
                Label("Favorites", systemImage: "heart")
            }
            Toggle(isOn: Binding(
                get: { model.flaggedOnly },
                set: { on in
                    if on {
                        model.showFlagged()
                        model.showingPlaces = false
                        model.showingPeople = false
                        showAlbumList = false
                    } else {
                        model.clearCollection()
                        model.section = .photos
                    }
                }
            )) {
                Label("Flagged", systemImage: "flag")
            }
            if !visible.isEmpty {
                Section("Type") {
                    ForEach(visible, id: \.self) { slug in
                        Toggle(isOn: Binding(
                            get: { mediaSlug == slug },
                            set: { on in
                                mediaSlug = on ? slug : nil
                                if on { showPhotos() }
                            }
                        )) {
                            Label("\(MediaKind.title(slug)) · \(PhotoCountText.grouped(mediaCounts[slug] ?? 0))", systemImage: MediaKind.symbol(slug))
                        }
                    }
                }
            }
            if model.backup.access == .allowed, counts.phoneTotal > 0 {
                Section("Backup") {
                    ForEach(backupStates, id: \.self) { status in
                        if counts.count(status) > 0 || model.backupFilter == status {
                            Toggle(isOn: Binding(
                                get: { model.backupFilter == status },
                                set: { _ in model.toggleBackupFilter(status) }
                            )) {
                                Label("\(status.chipTitle) · \(PhotoCountText.grouped(counts.count(status)))", systemImage: status.symbol)
                            }
                        }
                    }
                }
            }
            if phoneFilterIsActive {
                Button("Clear filters", role: .destructive, action: clearPhoneFilters)
            }
        } label: {
            Image(systemName: "line.3.horizontal.decrease.circle")
                .overlay(alignment: .topTrailing) {
                    if phoneFilterIsActive {
                        Circle()
                            .fill(AlbumenTheme.select)
                            .frame(width: 8, height: 8)
                            .offset(x: 2, y: -2)
                    }
                }
        }
        .accessibilityLabel(phoneFilterIsActive ? "Filter, on" : "Filter")
    }

    /// A single quiet row that appears only while a filter is on, so it is always clear how to turn it off.
    @ViewBuilder
    private var phoneActiveFilters: some View {
        if phoneFilterIsActive {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    if let slug = mediaSlug {
                        phoneFilterPill(MediaKind.title(slug)) { mediaSlug = nil }
                    }
                    if let status = model.backupFilter {
                        phoneFilterPill(status.chipTitle) { model.backupFilter = nil }
                    }
                    if model.favoritesOnly {
                        phoneFilterPill("Favorites") { model.favoritesOnly = false }
                    }
                    if model.flaggedOnly {
                        phoneFilterPill("Flagged") {
                            model.clearCollection()
                            model.section = .photos
                        }
                    }
                }
                .padding(.horizontal, 16)
            }
            .padding(.bottom, 8)
        }
    }

    private func phoneFilterPill(_ title: String, clear: @escaping () -> Void) -> some View {
        Button(action: clear) {
            HStack(spacing: 4) {
                Text(title)
                Image(systemName: "xmark.circle.fill")
            }
            .font(.caption)
            .foregroundStyle(AlbumenTheme.ink)
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .background(AlbumenTheme.line, in: Capsule())
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Remove filter \(title)")
    }

    /// Devices, Edit and Library live in one menu.
    private var phoneMoreMenu: some View {
        Menu {
            Section {
                Toggle(isOn: Binding(get: { !model.showingPlaces && !model.showingPeople && !showAlbumList }, set: { _ in openLibraryHome() })) {
                    Label("Events & Photos", systemImage: "photo.on.rectangle")
                }
                Toggle(isOn: Binding(get: { model.showingPlaces }, set: { _ in openPlaces() })) {
                    Label("Places", systemImage: "map")
                }
                Toggle(isOn: Binding(get: { model.showingPeople }, set: { _ in openPeople() })) {
                    Label("People", systemImage: "person.2")
                }
                Toggle(isOn: Binding(get: { showAlbumList }, set: { _ in openAlbums() })) {
                    Label("Albums", systemImage: "rectangle.stack")
                }
            }
            Button("Devices", systemImage: "iphone.and.arrow.forward") { showDevices = true }
            Button("Settings", systemImage: "gearshape") {
                model.refreshPreviewCacheSize()
                showPhoneSettings = true
            }
            Menu("Edit", systemImage: "pencil") {
                if selectedEvents.count >= 2 {
                    Button("Merge Events") {
                        let ids = selectedEvents.sorted()
                        selectedEvents = []
                        Task { await model.mergeEvents(ids) }
                    }
                }
                if let open = model.openDay, selectedPhotos.count == 1, let photo = selectedPhotos.first {
                    Button("Split at Photo") {
                        Task { await model.splitEvent(open, at: photo) }
                    }
                }
                if selectedEvents.count == 1, let id = selectedEvents.first {
                    Button("Rename Event") {
                        renameTarget = "event:\(id)"
                        renameText = model.eventTitle(id)
                    }
                }
                Button("Undo") { Task { await model.undoOrganize() } }
                    .disabled(model.eventDocument.ops.isEmpty)
            }
            Menu("Library", systemImage: "photo.on.rectangle") {
                Button("Choose folder", action: chooseFolder)
                if let chooseLibrary {
                    Button("Photos on this iPhone", action: chooseLibrary)
                }
                if let openMac {
                    Button("Photos on \(ConnectionCopy.host(model.libraryHostName))", action: openMac)
                }
                if let connectMac {
                    Button(ConnectionCopy.connectAffordance(model.libraryHostName), action: connectMac)
                }
                if let reconnectMac {
                    Button("Retry", action: reconnectMac)
                }
                if let unpairMac {
                    Button("Unpair", action: unpairMac)
                }
            }
            if model.backup.access == .askable, let ask = model.requestPhoneAccess {
                Button("Show this iPhone's photos here", systemImage: "iphone", action: ask)
            }
        } label: {
            Image(systemName: "ellipsis.circle")
        }
        .accessibilityLabel("More")
    }

    /// Scrolls away with the grid, so the photos get the screen.
    private var phoneHeader: some View {
        VStack(spacing: 0) {
            if showsPhoneChrome {
                Picker("Show", selection: Binding(
                    get: { model.section },
                    set: { value in
                        model.section = value
                        model.openDay = nil
                        model.backupFilter = nil
                        model.favoritesOnly = false
                        model.clearCollection()
                        model.showingPlaces = false
                        model.showingPeople = false
                        showAlbumList = false
                        mediaSlug = nil
                    }
                )) {
                    Text("Events").tag(LibraryModel.Section.events)
                    Text("Photos").tag(LibraryModel.Section.photos)
                }
                .pickerStyle(.segmented)
                .padding(.horizontal, 16)
                .padding(.bottom, 8)
                PhoneStatusLine(model: model, board: model.backup)
            }
            phoneActiveFilters
            if let focus = model.peopleFilter {
                PersonHeader(focus: focus, model: model, onBack: { model.closePerson() }, showsBack: false)
                    .padding(.horizontal, 16)
                    .padding(.bottom, 8)
                MergeSuggestionBanner(model: model, focus: focus)
            }
        }
    }

    private var compactBody: some View {
        NavigationStack {
            Group {
                if model.showingPlaces {
                    placesScreen
                } else if model.showingPeople {
                    PeopleScreen(model: model)
                } else if showAlbumList {
                    albumBrowser
                } else {
                    grid
                }
            }
            .background(AlbumenTheme.canvas)
            .navigationTitle(title)
            #if os(iOS)
            .navigationBarTitleDisplayMode(showsPhoneChrome ? .large : .inline)
            .searchable(text: $model.searchText, placement: .navigationBarDrawer(displayMode: .automatic), prompt: "Search")
            #endif
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    if model.peopleFilter != nil {
                        Button("People") { model.closePerson() }
                    } else if model.placeIDs != nil {
                        Button("Map") {
                            model.clearPlaceFilter()
                            model.showingPlaces = true
                        }
                    } else if model.openDay != nil {
                        Button("Events") { model.openDay = nil }
                    }
                }
                ToolbarItem(placement: .primaryAction) {
                    if model.busy {
                        ProgressView()
                    }
                }
                ToolbarItem(placement: .primaryAction) {
                    phoneFilterMenu
                }
                ToolbarItem(placement: .primaryAction) {
                    phoneMoreMenu
                }
                ToolbarItem(placement: .primaryAction) {
                    if !model.showingPlaces && !model.showingPeople && !showAlbumList {
                        Button(phoneSelecting ? "Done" : "Select") {
                            // Opening a photo records it as the current photo. Each selection starts empty.
                            selectedPhotos = []
                            selectedEvents = []
                            phoneSelecting.toggle()
                            selectionMessage = nil
                        }
                        .accessibilityIdentifier("phone-select")
                    }
                }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) {
                if phoneSelecting && phoneSelectionScreenVisible {
                    phoneSelectionBar
                }
            }
            .onChange(of: model.section) { _, _ in endPhoneSelection() }
            .onChange(of: model.openDay) { _, _ in endPhoneSelection() }
            .onChange(of: model.showingPlaces) { _, _ in endPhoneSelection() }
            .onChange(of: model.showingPeople) { _, _ in endPhoneSelection() }
            .onChange(of: showAlbumList) { _, _ in endPhoneSelection() }
            .alert("New Album", isPresented: $showNewAlbumForSelection) {
                TextField("Album name", text: $newAlbumForSelection)
                Button("Cancel", role: .cancel) { newAlbumForSelection = "" }
                Button("Create") {
                    let name = newAlbumForSelection.trimmingCharacters(in: .whitespacesAndNewlines)
                    newAlbumForSelection = ""
                    guard !name.isEmpty else { return }
                    Task {
                        guard !phoneSelectionIncomplete else {
                            selectionMessage = "Still loading this library. Try again in a moment."
                            return
                        }
                        let ids = phoneSelectionPhotoIDs
                        if let id = await model.createAlbum(named: name) {
                            await model.addToAlbum(id, paths: ids)
                            selectionMessage = "Added \(ids.count) to \(name)"
                        }
                    }
                }
            }
        }
    }


    private var sidebar: some View {
        ScrollView {
        VStack(alignment: .leading, spacing: 4) {
            Text("LIBRARY")
                .font(.caption.weight(.semibold))
                .foregroundStyle(AlbumenTheme.mute)
                .padding(.horizontal, 16)
                .padding(.top, 16)
            sectionButton("Events", system: "rectangle.stack", section: .events)
            sectionButton("Photos", system: "photo.on.rectangle", section: .photos)
            placesButton()
            peopleButton()
            favoritesButton()
            flaggedButton()
            mediaTypesSection
            albumsSection
            #if os(macOS)
            VStack(alignment: .leading, spacing: 8) {
                Text(PhotoCountText.line(model.catalog.photos.count, mixed: mediaMixed))
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                Button {
                    showSettings = true
                } label: {
                    Label("Settings…", systemImage: "gearshape")
                }
                .buttonStyle(.bordered)
            }
            .padding(12)
            #else
            VStack(alignment: .leading, spacing: 8) {
                Button("Choose folder", action: chooseFolder)
                    .buttonStyle(.bordered)
                if let chooseLibrary {
                    Button("Photos on this iPhone", action: chooseLibrary)
                        .buttonStyle(.bordered)
                }
                if let openMac {
                    Button("Photos on \(ConnectionCopy.host(model.libraryHostName))", action: openMac)
                        .buttonStyle(.bordered)
                }
                if let connectMac {
                    Button(ConnectionCopy.connectAffordance(model.libraryHostName), action: connectMac)
                        .buttonStyle(.bordered)
                }
                if let reconnectMac {
                    Button("Retry", action: reconnectMac)
                        .buttonStyle(.bordered)
                }
                Button("Settings") {
                    model.refreshPreviewCacheSize()
                    showPhoneSettings = true
                }
                .buttonStyle(.bordered)
                Text("\(ConnectionCopy.cacheSizeTitle) · \(model.savedPreviewLabel)")
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                if let unpairMac {
                    Button("Unpair", action: unpairMac)
                        .buttonStyle(.bordered)
                }
                Text(model.status)
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .fixedSize(horizontal: false, vertical: true)
                FingerprintStatusLine(watch: model.fingerprints)
                if !model.sourceLabel.isEmpty {
                    Text(model.sourceLabel)
                        .font(.caption2)
                        .foregroundStyle(AlbumenTheme.mute)
                        .lineLimit(3)
                }
                Text("Read only. Albumen keeps its own files in its data folder.")
                    .font(.caption2)
                    .foregroundStyle(AlbumenTheme.mute)
            }
            .padding(12)
            #endif
        }
        }
        .frame(minWidth: 200, idealWidth: 230, maxWidth: 260)
        .background(AlbumenTheme.sidebar)
    }

    private func sectionIsOn(_ section: LibraryModel.Section) -> Bool {
        #if os(macOS)
        let item: SidebarItem = section == .events ? .events : .photos
        return mediaSlug == nil && sidebarSelection.isHighlighted(item)
        #else
        return mediaSlug == nil && model.section == section && model.openDay == nil
            && !model.flaggedOnly && model.albumID == nil && model.smartAlbumID == nil && !model.favoritesOnly
        #endif
    }

    private func sectionButton(_ title: String, system: String, section: LibraryModel.Section) -> some View {
        let on = sectionIsOn(section)
        return Button {
            model.section = section
            model.openDay = nil
            model.favoritesOnly = false
            model.clearCollection()
            model.showingPlaces = false
            model.showingPeople = false
            model.placeIDs = nil
            model.peopleFilter = nil
            mediaSlug = nil
            #if os(macOS)
            sidebarSelection.select(section == .events ? .events : .photos)
            #endif
        } label: {
            Label(title, systemImage: system)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 6)
                .padding(.horizontal, 12)
                .foregroundStyle(on ? Color.white : AlbumenTheme.ink)
                .background(on ? AlbumenTheme.select : Color.clear)
                .clipShape(RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 8)
    }

    private func placesButton() -> some View {
        let on: Bool = {
            #if os(macOS)
            return mediaSlug == nil && sidebarSelection.isHighlighted(.places)
            #else
            return model.showingPlaces
            #endif
        }()
        return Button {
            model.placeIDs = nil
            model.openDay = nil
            model.clearCollection()
            model.showingPlaces = true
            model.peopleFilter = nil
            mediaSlug = nil
            #if os(macOS)
            sidebarSelection.select(.places)
            #endif
        } label: {
            Label("Places", systemImage: "map")
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 6)
                .padding(.horizontal, 12)
                .foregroundStyle(on ? Color.white : AlbumenTheme.ink)
                .background(on ? AlbumenTheme.select : Color.clear)
                .clipShape(RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 8)
    }

    private func peopleButton() -> some View {
        let on: Bool = {
            #if os(macOS)
            return mediaSlug == nil && sidebarSelection.isHighlighted(.people)
            #else
            return model.showingPeople
            #endif
        }()
        return Button {
            model.showingPeople = true
            model.showingPlaces = false
            model.openDay = nil
            model.clearCollection()
            model.peopleFilter = nil
            mediaSlug = nil
            #if os(macOS)
            sidebarSelection.select(.people)
            #endif
        } label: {
            Label("People & Pets", systemImage: "person.2")
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 6)
                .padding(.horizontal, 12)
                .foregroundStyle(on ? Color.white : AlbumenTheme.ink)
                .background(on ? AlbumenTheme.select : Color.clear)
                .clipShape(RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 8)
    }

    private func favoritesButton() -> some View {
        let on: Bool = {
            #if os(macOS)
            return mediaSlug == nil && sidebarSelection.isHighlighted(.favorites)
            #else
            return model.favoritesOnly && model.section == .photos && model.openDay == nil
            #endif
        }()
        return Button {
            model.section = .photos
            model.openDay = nil
            model.clearCollection()
            model.favoritesOnly = true
            model.peopleFilter = nil
            mediaSlug = nil
            #if os(macOS)
            sidebarSelection.select(.favorites)
            #endif
        } label: {
            Label("Favorites", systemImage: on ? "heart.fill" : "heart")
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 6)
                .padding(.horizontal, 12)
                .foregroundStyle(on ? Color.white : AlbumenTheme.ink)
                .background(on ? AlbumenTheme.select : Color.clear)
                .clipShape(RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 8)
    }

    private func flaggedButton() -> some View {
        let on: Bool = {
            #if os(macOS)
            return mediaSlug == nil && sidebarSelection.isHighlighted(.flagged)
            #else
            return model.flaggedOnly
            #endif
        }()
        return Button {
            model.showFlagged()
            mediaSlug = nil
            #if os(macOS)
            sidebarSelection.select(.flagged)
            #endif
        } label: {
            Label("Flagged", systemImage: on ? "flag.fill" : "flag")
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 6)
                .padding(.horizontal, 12)
                .foregroundStyle(on ? Color.white : AlbumenTheme.ink)
                .background(on ? AlbumenTheme.select : Color.clear)
                .clipShape(RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 8)
    }

    private var albumsSection: some View {
        DisclosureGroup(isExpanded: $albumsExpanded) {
            Button {
                Task {
                    if let id = await model.createAlbum(named: "Untitled Album") {
                        model.showAlbum(id)
                        #if os(macOS)
                        sidebarSelection.select(.albums)
                        renameTarget = "album:\(id)"
                        renameText = "Untitled Album"
                        #endif
                    }
                }
            } label: {
                Label("New Album", systemImage: "plus")
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .buttonStyle(.plain)
            .foregroundStyle(AlbumenTheme.ink)
            .padding(.horizontal, 12)
            .padding(.vertical, 4)
            ForEach(model.albumBook.userAlbums) { album in
                albumRow(album)
            }
            Button {
                    showSmartEditor = true
                } label: {
                    Label("New Smart Album", systemImage: "slider.horizontal.3")
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.plain)
                .foregroundStyle(AlbumenTheme.ink)
                .padding(.horizontal, 12)
                .padding(.vertical, 4)
            ForEach(model.smartBook.albums) { album in
                smartRow(album)
            }
            importedGroup("Takeout", source: "takeout")
            importedGroup("Photos Library", source: "photos-library")
            #if os(macOS)
            Button("Import Album Export…") { importTakeout() }
                .buttonStyle(.plain)
                .foregroundStyle(AlbumenTheme.mute)
                .padding(.horizontal, 12)
                .padding(.vertical, 4)
            Button("Import Photos Library…") { importPhotosLibrary() }
                .buttonStyle(.plain)
                .foregroundStyle(AlbumenTheme.mute)
                .padding(.horizontal, 12)
                .padding(.vertical, 4)
            #endif
        } label: {
            Text("ALBUMS")
                .font(.caption.weight(.semibold))
                .foregroundStyle(AlbumenTheme.mute)
        }
        .padding(.horizontal, 16)
        .padding(.top, 12)
    }

    private func albumRow(_ album: LibraryAlbum) -> some View {
        let on = model.albumID == album.id
        return Button {
            model.showAlbum(album.id)
            mediaSlug = nil
            #if os(macOS)
            sidebarSelection.select(.albums)
            #endif
        } label: {
            HStack {
                Label(album.name, systemImage: album.readOnly ? "square.stack" : "rectangle.stack")
                Spacer(minLength: 4)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.vertical, 6)
            .padding(.horizontal, 12)
            .foregroundStyle(on ? Color.white : AlbumenTheme.ink)
            .background(on ? AlbumenTheme.select : Color.clear)
            .clipShape(RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
        .contextMenu {
            if !album.readOnly {
                Button("Rename") {
                    renameTarget = "album:\(album.id)"
                    renameText = album.name
                }
                Button("Delete Album") { Task { await model.deleteAlbum(album.id) } }
            }
        }
    }

    private func smartRow(_ album: SmartAlbum) -> some View {
        let on = model.smartAlbumID == album.id
        return Button {
            model.showSmartAlbum(album.id)
            mediaSlug = nil
            #if os(macOS)
            sidebarSelection.select(.albums)
            #endif
        } label: {
            Label(album.name, systemImage: "sparkles")
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 6)
                .padding(.horizontal, 12)
                .foregroundStyle(on ? Color.white : AlbumenTheme.ink)
                .background(on ? AlbumenTheme.select : Color.clear)
                .clipShape(RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
        .contextMenu {
            #if os(macOS)
            Button("Edit Rules") {
                model.showSmartAlbum(album.id)
                showSmartEditor = true
            }
            #endif
            Button("Delete Smart Album") { Task { await model.deleteSmartAlbum(album.id) } }
        }
    }

    @ViewBuilder
    private func importedGroup(_ title: String, source: String) -> some View {
        let rows = model.albumBook.imported(from: source)
        if !rows.isEmpty {
            Text(title.uppercased())
                .font(.caption2.weight(.semibold))
                .foregroundStyle(AlbumenTheme.mute)
                .padding(.horizontal, 12)
                .padding(.top, 6)
            ForEach(rows) { album in
                albumRow(album)
            }
        }
    }

    #if os(macOS)
    private func importTakeout() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.prompt = "Import"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        Task { await model.importTakeout(from: url) }
    }

    private func importPhotosLibrary() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.prompt = "Import"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        Task { await model.importPhotosLibrary(from: url) }
    }

    private func macButton(_ title: String, system: String, item: SidebarItem) -> some View {
        let on = sidebarSelection.isHighlighted(item)
        return Button {
            sidebarSelection.select(item)
            if item == .agents {
                model.attachAgents()
            }
        } label: {
            Label(title, systemImage: system)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 6)
                .padding(.horizontal, 12)
                .foregroundStyle(on ? Color.white : AlbumenTheme.ink)
                .background(on ? AlbumenTheme.select : Color.clear)
                .clipShape(RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 8)
    }
    #endif

    private var mediaTypeChips: some View {
        let visible = MediaKind.order.filter { (mediaCounts[$0] ?? 0) > 0 }
        return Group {
            if !visible.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(visible, id: \.self) { slug in
                            Button {
                                mediaSlug = mediaSlug == slug ? nil : slug
                                model.section = .photos
                                model.openDay = nil
                                model.showingPlaces = false
                                model.showingPeople = false
                            } label: {
                                Label(MediaKind.title(slug), systemImage: MediaKind.symbol(slug))
                                    .font(.caption)
                            }
                            .buttonStyle(.bordered)
                            .tint(mediaSlug == slug ? AlbumenTheme.select : AlbumenTheme.mute)
                        }
                    }
                    .padding(.horizontal, 16)
                    .padding(.bottom, 8)
                }
            }
        }
    }

    private var mediaTypesSection: some View {
        let visible = MediaKind.order.filter { (mediaCounts[$0] ?? 0) > 0 }
        return Group {
            if !visible.isEmpty {
                DisclosureGroup(isExpanded: $mediaExpanded) {
                    ForEach(visible, id: \.self) { slug in
                        mediaTypeButton(slug)
                    }
                } label: {
                    Text("MEDIA TYPES")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(AlbumenTheme.mute)
                }
                .padding(.horizontal, 16)
                .padding(.top, 12)
            }
        }
    }

    private func mediaTypeButton(_ slug: String) -> some View {
        let on = mediaSlug == slug
        let count = mediaCounts[slug] ?? 0
        return Button {
            mediaSlug = slug
            model.section = .photos
            model.openDay = nil
            model.showingPlaces = false
            model.showingPeople = false
            model.placeIDs = nil
            model.peopleFilter = nil
            #if os(macOS)
            sidebarSelection.select(.photos)
            #endif
        } label: {
            HStack(spacing: 8) {
                Label(MediaKind.title(slug), systemImage: MediaKind.symbol(slug))
                Spacer(minLength: 8)
                Text(PhotoCountText.grouped(count))
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(on ? Color.white.opacity(0.85) : AlbumenTheme.mute)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.vertical, 6)
            .padding(.horizontal, 12)
            .foregroundStyle(on ? Color.white : AlbumenTheme.ink)
            .background(on ? AlbumenTheme.select : Color.clear)
            .clipShape(RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
    }

    private var detail: some View {
        #if os(macOS)
        Group {
            switch sidebarSelection.item {
            case .events, .photos, .favorites, .flagged, .albums:
                if folderAccess.initialized && model.pairedDevice == nil
                    && model.selectedLibrary == nil && LanHost.shared.library == nil {
                    MacFirstRunView(model: model, chooseFolder: chooseFolder)
                } else {
                    VStack(alignment: .leading, spacing: 0) {
                        titleBar
                        grid
                        MacBrowseBar()
                    }
                }
            case .places:
                placesScreen
            case .people:
                PeopleScreen(model: model)
            case .pair:
                PairingPanel(model: model, close: { sidebarSelection.select(.events) })
            case .agents:
                AgentsPanel()
            case .diagnostics:
                DiagnosticsPanel()
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        #else
        VStack(alignment: .leading, spacing: 0) {
            titleBar
            grid
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        #endif
    }

    @ViewBuilder
    private var grid: some View {
        if showsEvents {
            EventGrid(
                events: gridEvents,
                compact: sizeClass == .compact,
                header: sizeClass == .compact ? AnyView(phoneHeader) : nil,
                content: LibraryContent.decide(
                    itemCount: gridEvents.count,
                    needsFullCatalog: false,
                    detail: model.detail,
                    loadPending: model.loadPending
                ),
                loadingText: LibraryContent.loadingText(libraryName: model.sourceLabel, photoCount: model.savedPhotoCount),
                emptyText: model.pairedDevice != nil && model.linkState != .online
                    ? "Your library will show here when \(ConnectionCopy.host(model.libraryHostName)) is reachable."
                    : "No events yet.",
                thumbs: model.thumbs,
                selected: selectedEvents,
                open: { event in
                    model.openDay = event.id
                    selectedPhotos = []
                },
                toggle: { event in
                    if selectedEvents.contains(event.id) {
                        selectedEvents.remove(event.id)
                    } else {
                        selectedEvents.insert(event.id)
                    }
                },
                selecting: phoneSelecting,
                dropPhotos: { event, paths in
                    Task { await model.movePhotos(paths, to: event.id) }
                },
                dropEvent: { target, source in
                    Task { await reorder(source, before: target.id) }
                }
            )
        } else {
            VStack(spacing: 0) {
                if let focus = model.peopleFilter, sizeClass != .compact {
                    MergeSuggestionBanner(model: model, focus: focus)
                }
                if let smart = model.selectedSmartAlbum() {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(smart.matchAll ? "All of these rules" : "Any of these rules")
                        ForEach(Array(smart.rules.enumerated()), id: \.offset) { _, rule in
                            Text(rule.summary)
                        }
                        #if os(iOS)
                        if smart.rules.contains(where: { $0.field == "semantic" }) {
                            Text("Looks like… is shown as it was saved.")
                        }
                        #endif
                    }
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 16)
                    .padding(.top, 8)
                }
                #if os(macOS)
                if model.openDay != nil {
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 8) {
                            ForEach(model.events) { event in
                                Text(event.title)
                                    .font(.caption)
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 6)
                                    .background(event.id == model.openDay ? AlbumenTheme.select : AlbumenTheme.line)
                                    .clipShape(Capsule())
                                    .dropDestination(for: String.self) { items, _ in
                                        let paths = items.flatMap { item in
                                            item.split(separator: "\n").compactMap { line -> String? in
                                                let text = String(line)
                                                guard text.hasPrefix("photo:") else { return nil }
                                                return String(text.dropFirst(6))
                                            }
                                        }
                                        guard !paths.isEmpty, event.id != model.openDay else { return false }
                                        Task { await model.movePhotos(paths, to: event.id) }
                                        return true
                                    }
                            }
                        }
                        .padding(.horizontal, 16)
                        .padding(.vertical, 8)
                    }
                }
                #endif
                PhotoGrid(
                    compact: sizeClass == .compact,
                    header: sizeClass == .compact ? AnyView(phoneHeader) : nil,
                    photos: gridPhotos,
                    thumbs: model.thumbs,
                    board: model.backup,
                    favoriteIDs: favoriteIDs,
                    flaggedIDs: Set(model.annotations.compactMap { path, mark in mark.flagged ? path : nil }),
                    previewOnlyIDs: Set(gridPhotos.filter { model.previewOnly($0) }.map(\.id)),
                    selected: selectedPhotos,
                    transcriptSnippets: filterQuery.isActive ? transcriptSnippets : [:],
                    emptyText: gridPhotos.isEmpty && LibraryContent.decide(
                        itemCount: gridPhotos.count,
                        needsFullCatalog: true,
                        detail: model.detail,
                        loadPending: model.loadPending || model.busy
                    ) == .loading
                        ? LibraryContent.loadingText(libraryName: model.sourceLabel, photoCount: model.savedPhotoCount)
                        : (model.backupFilter != nil
                            ? "Nothing here right now."
                            : (mediaSlug == nil ? "No photos to show." : "Nothing in this collection yet.")),
                    setKeyPhoto: model.peopleFilter == nil ? nil : { photo in
                        if let id = model.peopleFilter?.id {
                            model.setKeyPhoto(id, path: photo.id)
                        }
                    },
                    removeFromPerson: model.peopleFilter == nil ? nil : { photo in
                        if let id = model.peopleFilter?.id {
                            model.removePhoto(photo.id, from: id)
                        }
                    },
                    togglePhoto: { photo in
                        if selectedPhotos.contains(photo.id) {
                            selectedPhotos.remove(photo.id)
                        } else {
                            selectedPhotos.insert(photo.id)
                        }
                    },
                    selecting: phoneSelecting,
                ) { photo in
                    #if os(macOS)
                    if NSEvent.modifierFlags.contains(.command) {
                        if selectedPhotos.contains(photo.id) {
                            selectedPhotos.remove(photo.id)
                        } else {
                            selectedPhotos.insert(photo.id)
                        }
                        return
                    }
                    #endif
                    selectedPhotos = [photo.id]
                    #if os(iOS)
                    if SpeedProbe.enabled { SpeedProbe.shared.openStarted(photo.id) }
                    #endif
                    if filterQuery.isActive, let snippet = transcriptSnippets[photo.id],
                       MediaKind.kind(of: photo) == "video" || MediaPlayback.isVideo(name: photo.name)
                    {
                        model.transcriptJump = TranscriptJump(
                            photoID: photo.id,
                            segmentStart: snippet.startSeconds,
                            phrase: snippet.text
                        )
                    } else {
                        model.transcriptJump = nil
                    }
                    model.viewer = photo
                }
            }
        }
    }

    private var titleBar: some View {
        HStack(spacing: 12) {
            if let focus = model.peopleFilter {
                PersonHeader(focus: focus, model: model) {
                    model.closePerson()
                    #if os(macOS)
                    sidebarSelection.select(.people)
                    #endif
                }
            } else if model.placeIDs != nil {
                Button("Map") {
                    model.clearPlaceFilter()
                    model.showingPlaces = true
                    #if os(macOS)
                    sidebarSelection.select(.places)
                    #endif
                }
                .buttonStyle(.bordered)
            } else if model.openDay != nil {
                Button("Events") { model.openDay = nil }
                    .buttonStyle(.bordered)
            }
            if selectedEvents.count >= 2 {
                Button("Merge") {
                    let ids = selectedEvents.sorted()
                    selectedEvents = []
                    Task { await model.mergeEvents(ids) }
                }
                .buttonStyle(.bordered)
            }
            if let open = model.openDay, selectedPhotos.count == 1, let photo = selectedPhotos.first {
                Button("Split") {
                    Task { await model.splitEvent(open, at: photo) }
                }
                .buttonStyle(.bordered)
            }
            if selectedEvents.count == 1, let id = selectedEvents.first {
                Button("Rename") {
                    renameTarget = "event:\(id)"
                    renameText = model.eventTitle(id)
                }
                .buttonStyle(.bordered)
            }
            #if os(macOS)
            if !model.eventDocument.ops.isEmpty {
                Button("Undo") { Task { await model.undoOrganize() } }
                    .keyboardShortcut("z", modifiers: .command)
                    .buttonStyle(.bordered)
            }
            Button("Flag") { flagSelection() }
                .keyboardShortcut(".", modifiers: [])
                .buttonStyle(.bordered)
                .opacity(0.01)
                .frame(width: 1, height: 1)
                .accessibilityHidden(true)
            #endif
            if model.peopleFilter == nil {
                Text(title)
                    .font(.headline)
                    .foregroundStyle(AlbumenTheme.ink)
            }
            searchRow
            Spacer()
            if model.busy {
                ProgressView().controlSize(.small)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(AlbumenTheme.sidebar)
    }

    private var showsEvents: Bool {
        let blocked = mediaSlug != nil || model.peopleFilter != nil || model.openDay != nil
            || model.favoritesOnly || model.flaggedOnly || model.albumID != nil || model.smartAlbumID != nil
        if blocked { return false }
        #if os(macOS)
        return sidebarSelection.item == .events
        #else
        return model.section == .events
        #endif
    }

    private var title: String {
        if model.showingPlaces && model.placeIDs == nil { return "Places" }
        if model.showingPeople && model.peopleFilter == nil { return "People" }
        if showAlbumList { return "Albums" }
        if let focus = model.peopleFilter {
            return focus.name.isEmpty ? "Unnamed" : focus.name
        }
        if let day = model.openDay {
            return model.eventTitle(day)
        }
        if model.flaggedOnly {
            return "Flagged"
        }
        if let album = model.selectedAlbum() {
            return album.name
        }
        if let album = model.selectedSmartAlbum() {
            return album.name
        }
        if model.placeIDs != nil {
            let count = model.placeIDs?.count ?? 0
            return "\(count) photos here"
        }
        if let mediaSlug {
            return MediaKind.title(mediaSlug)
        }
        if model.favoritesOnly {
            return "Favorites"
        }
        #if os(macOS)
        return sidebarSelection.item == .photos ? "Photos" : "Events"
        #else
        return model.section == .events ? "Events" : "Photos"
        #endif
    }

    private var albumBrowser: some View {
        let takeout = model.albumBook.imported(from: "takeout")
        let photos = model.albumBook.imported(from: "photos-library")
        return List {
            Section("Albums") {
                ForEach(model.albumBook.userAlbums) { album in
                    Button(album.name) {
                        model.showAlbum(album.id)
                        showAlbumList = false
                    }
                }
                TextField("New album", text: $newAlbumName)
                Button("Create Album") {
                    let name = newAlbumName
                    newAlbumName = ""
                    Task {
                        if let id = await model.createAlbum(named: name.isEmpty ? "Untitled Album" : name) {
                            model.showAlbum(id)
                            showAlbumList = false
                        }
                    }
                }
            }
            Section("Smart Albums") {
                ForEach(model.smartBook.albums) { album in
                    VStack(alignment: .leading, spacing: 4) {
                        Button(album.name) {
                            model.showSmartAlbum(album.id)
                            showAlbumList = false
                        }
                        Text(album.matchAll ? "All of these rules" : "Any of these rules")
                            .font(.caption)
                            .foregroundStyle(AlbumenTheme.mute)
                        ForEach(Array(album.rules.enumerated()), id: \.offset) { _, rule in
                            Text(rule.summary)
                                .font(.caption)
                                .foregroundStyle(AlbumenTheme.mute)
                        }
                        #if os(iOS)
                        if album.rules.contains(where: { $0.field == "semantic" }) {
                            Text("Looks like… is shown as it was saved.")
                                .font(.caption)
                                .foregroundStyle(AlbumenTheme.mute)
                        }
                        #endif
                    }
                }
                Button("New Smart Album") { showSmartEditor = true }
            }
            if !takeout.isEmpty {
                Section("Takeout") {
                    ForEach(takeout) { album in
                        Button(album.name) {
                            model.showAlbum(album.id)
                            showAlbumList = false
                        }
                    }
                }
            }
            if !photos.isEmpty {
                Section("Photos Library") {
                    ForEach(photos) { album in
                        Button(album.name) {
                            model.showAlbum(album.id)
                            showAlbumList = false
                        }
                    }
                }
            }
        }
        .scrollContentBackground(.hidden)
        .background(AlbumenTheme.canvas)
    }

    private var renameSheet: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Rename")
                .font(.headline)
            TextField("Name", text: $renameText)
                .textFieldStyle(.roundedBorder)
            HStack {
                Button("Cancel") { renameTarget = nil }
                Spacer()
                Button("Save") {
                    let text = renameText
                    let target = renameTarget
                    renameTarget = nil
                    Task {
                        if let target, target.hasPrefix("event:") {
                            await model.renameEvent(String(target.dropFirst(6)), title: text)
                        } else if let target, target.hasPrefix("album:") {
                            await model.renameAlbum(String(target.dropFirst(6)), name: text)
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
            }
        }
        .padding(20)
        .desktopMinSize(width: 280)
        .background(AlbumenTheme.canvas)
    }

    private var phoneSelectionScreenVisible: Bool {
        !model.showingPlaces && !model.showingPeople && !showAlbumList
    }

    #if os(macOS)
    /// Starts a slideshow from the current selection, an open event or album,
    /// or the whole current view when nothing is selected.
    private func startSlideshow() {
        let albumOpen = model.albumID != nil || model.smartAlbumID != nil
        let eventsView = showsEvents && model.openDay == nil
        MacSlideshow.shared.noteLibrary(model.selectedLibrary?.path)
        if model.detail == .summary {
            var request = SlideshowIndexRequest()
            request.selectedPhotoIDs = selectedPhotos
            request.eventsView = eventsView
            request.selectedEventIDs = selectedEvents
            request.openDay = model.openDay
            request.albumID = model.albumID
            request.smartAlbumID = model.smartAlbumID
            request.query = filterQuery
            request.collection = collectionQuery
            request.people = model.peopleFilter?.members
            request.places = model.placeIDs
            request.mediaSlug = mediaSlug
            request.backupFilter = model.backupFilter
            if let status = model.backupFilter, status != .onMacOnly {
                request.backupPhotos = model.photos(withStatus: status)
            }
            let captured = request
            let library = model.selectedLibrary?.path
            let source = model.sourceLabel
            let root = try? AlbumenDataFolder.root()
            let model = self.model
            MacSlideshow.shared.prepare {
                let needsFilters = captured.query.isActive || captured.collection.flaggedOnly
                var index: SlideshowIndex?
                if let root {
                    index = await Task.detached(priority: .userInitiated) {
                        SlideshowIndex.load(dataRoot: root, libraryPath: library, filters: needsFilters || captured.collection.isActive)
                    }.value
                }
                if Task.isCancelled { return nil }

                // A smart album's matches, or a library whose index is still
                // being saved, are ready once the library itself is full.
                let needsFull = index == nil || captured.smartAlbumID != nil
                if needsFull {
                    for _ in 0..<150 {
                        if Task.isCancelled { return nil }
                        if model.selectedLibrary?.path != library { return nil }
                        if model.detail == .full {
                            index = model.slideshowIndexForFullLibrary()
                            break
                        }
                        try? await Task.sleep(nanoseconds: 200_000_000)
                    }
                } else if let loaded = index {
                    index?.replaceCatalog(model.slideshowCatalog(addingPhonePhotosTo: loaded.catalog))
                }
                guard !Task.isCancelled,
                      model.selectedLibrary?.path == library,
                      (model.sourceLabel == source || model.detail == .full),
                      var ready = index
                else { return nil }
                var finalRequest = captured
                if captured.smartAlbumID != nil {
                    guard model.detail == .full else { return nil }
                    // Let the smart album finish matching against the full library.
                    for _ in 0..<25 where model.smartMatches.isEmpty {
                        try? await Task.sleep(nanoseconds: 200_000_000)
                        if Task.isCancelled { return nil }
                    }
                    finalRequest.collection.smartIDs = model.smartMatches
                }
                if captured.query.isActive {
                    if !model.transcripts.isEmpty { ready.transcripts = model.transcripts }
                    if !model.peopleClusters.isEmpty { ready.people = model.peopleClusters }
                    if !model.annotations.isEmpty { ready.marks = model.annotations }
                }
                let resolved = ready
                let chosen = finalRequest
                return await Task.detached(priority: .userInitiated) {
                    resolved.choose(chosen)
                }.value
            }
            return
        }
        let picked = SlideshowSource.choose(
            view: gridPhotos,
            selectedPhotoIDs: selectedPhotos,
            eventsView: eventsView,
            events: gridEvents,
            selectedEventIDs: selectedEvents,
            openEvent: model.openDay != nil,
            albumOpen: albumOpen
        )
        MacSlideshow.shared.start(photos: picked.photos, origin: picked.origin)
    }
    #endif

    /// Leaving the screen ends selection mode, so a later action never uses an earlier selection.
    private func endPhoneSelection() {
        guard phoneSelecting else { return }
        phoneSelecting = false
        selectedPhotos = []
        selectedEvents = []
        selectionMessage = nil
    }

    /// Photo ids the current iPhone selection covers: selected photos, plus every photo of a selected event.
    private var phoneSelectionPhotoIDs: [String] {
        var ids = selectedPhotos
        if showsEvents && model.openDay == nil {
            for event in gridEvents where selectedEvents.contains(event.id) {
                for photo in event.photos { ids.insert(photo.id) }
            }
        }
        return ids.sorted()
    }

    /// True when a selected event is still a saved summary, which holds only its cover,
    /// so the event's other photos are not known yet.
    private var phoneSelectionIncomplete: Bool {
        guard showsEvents, model.openDay == nil else { return false }
        return gridEvents.contains { event in
            selectedEvents.contains(event.id) && (event.summaryCount ?? event.photos.count) > event.photos.count
        }
    }

    private var phoneSelectionCountText: String {
        if showsEvents && model.openDay == nil && selectedPhotos.isEmpty {
            let n = selectedEvents.count
            return n == 0 ? "Select Events" : (n == 1 ? "1 Event Selected" : "\(n) Events Selected")
        }
        let n = selectedPhotos.count
        return n == 0 ? "Select Photos" : (n == 1 ? "1 Photo Selected" : "\(n) Photos Selected")
    }

    private var phoneSelectionPhotos: [LibraryPhoto] {
        let ids = Set(phoneSelectionPhotoIDs)
        var seen = Set<String>()
        var out: [LibraryPhoto] = []
        let eventPhotos = gridEvents.flatMap(\.photos)
        for photo in model.photos + gridPhotos + model.localPhonePhotos + eventPhotos where ids.contains(photo.id) && seen.insert(photo.id).inserted {
            out.append(photo)
        }
        return out
    }

    /// Photos whose favorite can be changed here. A phone photo shown beside the Mac library
    /// cannot be marked from this view, the same as in the viewer.
    private var phoneSelectionMarkablePhotos: [LibraryPhoto] {
        phoneSelectionPhotos.filter { $0.assetLocalID == nil || model.browsingPhonePhotos }
    }

    /// Count and actions while the iPhone is in selection mode.
    private var phoneSelectionBar: some View {
        let ids = phoneSelectionPhotoIDs
        let markableNow = phoneSelectionMarkablePhotos
        let allFavorite = !markableNow.isEmpty && markableNow.allSatisfy { model.isFavorite($0) }
        return VStack(spacing: 6) {
            Text(phoneSelectionCountText)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(AlbumenTheme.ink)
                .accessibilityIdentifier("phone-selection-count")
            if let selectionMessage {
                Text(selectionMessage)
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .accessibilityIdentifier("phone-selection-message")
            }
            HStack(spacing: 18) {
                Button {
                    Task {
                        guard !phoneSelectionIncomplete else {
                            selectionMessage = "Still loading this library. Try again in a moment."
                            return
                        }
                        let markable = phoneSelectionMarkablePhotos
                        guard !markable.isEmpty else {
                            selectionMessage = "These photos can't be marked as favorites here."
                            return
                        }
                        for photo in markable where model.isFavorite(photo) == allFavorite {
                            await model.toggleFavorite(photo)
                        }
                        let skipped = phoneSelectionPhotos.count - markable.count
                        var message = allFavorite ? "Removed from Favorites" : "Added to Favorites"
                        if skipped > 0 { message += " (\(skipped) could not be changed here)" }
                        selectionMessage = message
                    }
                } label: {
                    Label(allFavorite ? "Unfavorite" : "Favorite", systemImage: allFavorite ? "heart.slash" : "heart")
                        .labelStyle(.iconOnly)
                        .font(.title3)
                }
                .disabled(ids.isEmpty)
                .accessibilityLabel(allFavorite ? "Unfavorite" : "Favorite")
                .accessibilityIdentifier("phone-selection-favorite")

                Menu {
                    ForEach(model.albumBook.userAlbums) { album in
                        Button(album.name) {
                            Task {
                                guard !phoneSelectionIncomplete else {
                                    selectionMessage = "Still loading this library. Try again in a moment."
                                    return
                                }
                                let current = phoneSelectionPhotoIDs
                                await model.addToAlbum(album.id, paths: current)
                                selectionMessage = "Added \(current.count) to \(album.name)"
                            }
                        }
                    }
                    Button("New Album…") { showNewAlbumForSelection = true }
                } label: {
                    Label("Add to Album", systemImage: "rectangle.stack.badge.plus")
                        .labelStyle(.iconOnly)
                        .font(.title3)
                }
                .disabled(ids.isEmpty)
                .accessibilityLabel("Add to Album")
                .accessibilityIdentifier("phone-selection-add-album")

                #if os(iOS)
                Button {
                    PhoneBackupRunner.shared.backUpNow()
                    selectionMessage = "Backing up now"
                } label: {
                    Label("Back up", systemImage: "arrow.up.circle")
                        .labelStyle(.iconOnly)
                        .font(.title3)
                }
                .accessibilityLabel("Back up")
                .accessibilityIdentifier("phone-selection-back-up")
                #endif
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 8)
        .background(.bar)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("phone-selection-bar")
    }

    private func flagSelection() {
        let ids = selectedPhotos
        let photo = model.viewer ?? model.photos.first { ids.contains($0.id) }
        guard let photo else { return }
        Task { await model.toggleFlag(photo) }
    }

    private func reorder(_ source: String, before target: String) async {
        var ids = model.events.map(\.id)
        guard let from = ids.firstIndex(of: source), let to = ids.firstIndex(of: target), from != to else { return }
        let id = ids.remove(at: from)
        ids.insert(id, at: to)
        await model.reorderEvents(ids)
    }

    private var searchRow: some View {
        HStack(spacing: 8) {
            TextField("Search name, date, folder, favorites", text: $model.searchText)
                .textFieldStyle(.roundedBorder)
            Button {
                model.favoritesOnly.toggle()
                #if os(macOS)
                if model.favoritesOnly {
                    sidebarSelection.select(.favorites)
                    model.section = .photos
                    model.openDay = nil
                } else if sidebarSelection.item == .favorites {
                    sidebarSelection.select(.photos)
                }
                #endif
            } label: {
                Image(systemName: model.favoritesOnly ? "heart.fill" : "heart")
            }
            .buttonStyle(.bordered)
            .help("Favorites")
        }
    }

    private var filterToken: String {
        "\(model.catalogRevision)|\(model.marksRevision)|\(model.peopleRevision)|\(model.transcriptsRevision)|\(model.favoritesOnly)|\(model.searchText)|\(model.openDay ?? "")|\(model.flaggedOnly)|\(model.albumID ?? "")|\(model.smartAlbumID ?? "")|\(model.collectionRevision)"
    }

    private var mediaToken: String {
        "\(mediaSlug ?? "")|\(model.catalogRevision)|\(model.openDay ?? "")|\(filterQuery.isActive)"
    }

    private func applyMediaFilter() async {
        guard let slug = mediaSlug else {
            mediaShown = nil
            return
        }
        let base = gridBasePhotos
        let found = await Task.detached(priority: .userInitiated) {
            MediaKind.filter(base, slug: slug)
        }.value
        guard mediaSlug == slug else { return }
        mediaShown = MediaShown(slug: slug, photos: found)
    }

    private func applyFilter() async {
        let query = filterQuery
        let collection = collectionQuery
        guard query.isActive || collection.isActive else {
            shownPhotos = []
            shownEvents = []
            transcriptSnippets = [:]
            return
        }
        let day = model.openDay
        let photos = day.map { model.photos(on: $0) } ?? model.photos
        let events = model.events
        let marks = model.annotations
        let albums = VisionClusterer.albums(from: model.peopleClusters)
        let transcripts = model.transcripts
        let filtered = await Task.detached(priority: .userInitiated) {
            let unfiltered = photos
            let events = LibrarySearch.events(events, marks: marks, query: query, albums: albums, transcripts: transcripts)
            let photos = LibraryGridPhotos.filtered(
                unfiltered, query: query, collection: collection,
                marks: marks, albums: albums, transcripts: transcripts
            )
            var snippets: [String: TranscriptMatchSnippet] = [:]
            if query.isActive, !transcripts.isEmpty {
                for photo in photos {
                    if let snippet = LibrarySearch.transcriptSnippet(for: photo.id, query: query, transcripts: transcripts) {
                        snippets[photo.id] = snippet
                    }
                }
            }
            return (photos, events, snippets)
        }.value
        shownPhotos = filtered.0
        shownEvents = filtered.1
        transcriptSnippets = filtered.2
        if mediaSlug != nil, filterQuery.isActive {
            await applyMediaFilter()
        }
    }

    private var placesScreen: some View {
        PlacesMap(pins: model.placePins, focus: model.placeFocus) { cluster in
            Task {
                await model.openPlace(cluster)
                #if os(macOS)
                sidebarSelection.select(.photos)
                #endif
            }
        }
        .task {
            model.preparePlacePins()
            while !Task.isCancelled {
                await model.refreshPlaces()
                try? await Task.sleep(nanoseconds: 15_000_000_000)
            }
        }
        .onChange(of: model.geoPoints.count) { _, _ in
            model.placePins.refresh()
        }
    }
}

/// The photos for one media-type chip, filtered off the main actor.
struct MediaShown {
    let slug: String
    let photos: [LibraryPhoto]
}

#if os(macOS)
extension EventGrid {
    fileprivate var macEventColumns: [GridItem] { macColumns }
}
#else
extension EventGrid {
    fileprivate var macEventColumns: [GridItem] { columns }
}
#endif

struct EventGrid: View {
    let events: [LibraryEvent]
    /// On a phone the grid uses fixed, measured tiles (see PhoneGridLayout).
    var compact = false
    /// Sits at the top of the scrolling content, so it scrolls away with the photos.
    var header: AnyView? = nil
    @State private var measured = PhoneGridLayout.referenceWidth
    var content: LibraryContent = .ready
    var loadingText = "Loading your library…"
    var emptyText = "No events yet."
    /// Passed through to each tile. The grid itself does not watch thumbnail
    /// updates, so a new preview does not diff the whole library.
    let thumbs: ThumbnailStore
    var selected: Set<String> = []
    let open: (LibraryEvent) -> Void
    var toggle: ((LibraryEvent) -> Void)?
    /// iPhone selection mode: a tap selects the event instead of opening it.
    var selecting = false
    var dropPhotos: ((LibraryEvent, [String]) -> Void)?
    var dropEvent: ((LibraryEvent, String) -> Void)?

    private let columns = [GridItem(.adaptive(minimum: 180, maximum: 240), spacing: 16)]
    #if os(macOS)
    @ObservedObject private var sizes = MacThumbnailSize.shared
    private var macColumns: [GridItem] {
        let side = CGFloat(sizes.size) + 12
        return [GridItem(.adaptive(minimum: side, maximum: side), spacing: 16)]
    }
    #endif

    var body: some View {
        eventScroll(compact ? PhoneGridLayout.events(width: measured) : nil)
            .onPreferenceChange(PhoneWidthKey.self) { if compact, $0 > 0 { measured = $0 } }
    }

    private func eventScroll(_ metrics: PhoneGridLayout.Metrics?) -> some View {
        ScrollView {
            VStack(spacing: 0) {
            // Later tiles are on top by default; the header keeps its own touches.
            header
                .zIndex(1)
            PhoneWidthProbe()
            if events.isEmpty {
                if content == .loading {
                    HStack(spacing: 10) {
                        ProgressView()
                        Text(loadingText)
                            .foregroundStyle(AlbumenTheme.mute)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(24)
                } else {
                    Text(emptyText)
                        .foregroundStyle(AlbumenTheme.mute)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(24)
                }
            } else {
                LazyVGrid(
                    columns: metrics.map { m in Array(repeating: GridItem(.fixed(m.tile), spacing: m.spacing), count: m.columns) } ?? macEventColumns,
                    spacing: metrics?.rowSpacing ?? 22
                ) {
                    ForEach(events) { event in
                        Button {
                            #if os(macOS)
                            if NSEvent.modifierFlags.contains(.command) {
                                toggle?(event)
                                return
                            }
                            #endif
                            #if os(iOS)
                            if selecting {
                                toggle?(event)
                                return
                            }
                            #endif
                            open(event)
                        } label: {
                            EventTile(event: event, thumbs: thumbs, metrics: metrics)
                            #if os(macOS)
                                .modifier(EventSkimHover(event: event))
                            #endif
                                .overlay(
                                    RoundedRectangle(cornerRadius: 6)
                                        .stroke(selected.contains(event.id) ? AlbumenTheme.select : Color.clear, lineWidth: 3)
                                        .allowsHitTesting(false)
                                )
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
        .accessibilityIdentifier("tile")
                        .contextMenu {
                            Button(selected.contains(event.id) ? "Deselect" : "Select") { toggle?(event) }
                        }
                        #if os(macOS)
                        .draggable("event:\(event.id)")
                        .dropDestination(for: String.self) { items, _ in
                            var photos: [String] = []
                            var movedEvent: String?
                            for item in items {
                                for line in item.split(separator: "\n") {
                                    let text = String(line)
                                    if text.hasPrefix("photo:") {
                                        photos.append(String(text.dropFirst(6)))
                                    } else if text.hasPrefix("event:") {
                                        movedEvent = String(text.dropFirst(6))
                                    }
                                }
                            }
                            if !photos.isEmpty { dropPhotos?(event, photos) }
                            if let movedEvent, movedEvent != event.id { dropEvent?(event, movedEvent) }
                            return !photos.isEmpty || movedEvent != nil
                        }
                        #endif
                    }
                }
                .padding(metrics == nil ? EdgeInsets(top: 20, leading: 20, bottom: 20, trailing: 20) : EdgeInsets(top: 8, leading: metrics!.inset, bottom: 24, trailing: metrics!.inset))
            }
            }
        }
        .background(AlbumenTheme.canvas)
    }
}

struct EventTile: View {
    let event: LibraryEvent
    @ObservedObject var thumbs: ThumbnailStore
    private var fillValue: String {
        guard let id = event.photos.first?.id, thumbs.image(for: id) != nil else { return "empty" }
        return "filled"
    }
    /// Set on a phone: one measured square card, no stacked edge, so cards never overlap.
    var metrics: PhoneGridLayout.Metrics? = nil
    #if os(macOS)
    @ObservedObject private var sizes = MacThumbnailSize.shared
    @ObservedObject private var skim = EventSkim.shared
    #endif
    private var macTileWidth: CGFloat {
        #if os(macOS)
        return CGFloat(sizes.size)
        #else
        return 168
        #endif
    }
    private var macTileHeight: CGFloat { (macTileWidth * 126 / 168).rounded() }

    var body: some View {
        eventBody
            .accessibilityIdentifier(fillValue == "filled" ? "thumb-filled" : "thumb-empty")
            #if os(iOS)
            .speedGridProbe(filled: fillValue == "filled")
            #endif
    }

    @ViewBuilder
    private var eventBody: some View {
        if let metrics {
            VStack(alignment: .leading, spacing: metrics.captionGap) {
                tileImage
                    .frame(width: metrics.tile, height: metrics.tile)
                    .clipShape(RoundedRectangle(cornerRadius: 8))
                VStack(alignment: .leading, spacing: 2) {
                    Text(event.title)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(AlbumenTheme.ink)
                        .lineLimit(1)
                    Text(event.countLabel)
                        .font(.caption)
                        .foregroundStyle(AlbumenTheme.mute)
                        .lineLimit(1)
                }
                .frame(width: metrics.tile, height: metrics.captionHeight, alignment: .topLeading)
            }
            .frame(width: metrics.tile, height: metrics.rowHeight, alignment: .topLeading)
            // Include the caption and bound the tile to what is visible.
            .contentShape(Rectangle())
            .task(id: event.photos.first?.id) {
                if let photo = event.photos.first {
                    await thumbs.loadThumb(photo)
                }
            }
        } else {
            VStack(spacing: 8) {
                ZStack {
                    tileImage
                        .frame(width: macTileWidth, height: macTileHeight)
                        .clipShape(RoundedRectangle(cornerRadius: 4))
                        .offset(x: 8, y: -8)
                        .opacity(0.55)
                    macFront
                        .frame(width: macTileWidth, height: macTileHeight)
                        .clipShape(RoundedRectangle(cornerRadius: 4))
                }
                .frame(height: macTileHeight + 14)
                Text(event.title)
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(AlbumenTheme.ink)
                    .lineLimit(1)
                Text(event.countLabel)
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
            }
            .task(id: event.photos.first?.id) {
                if let photo = event.photos.first {
                    await thumbs.loadThumb(photo)
                }
            }
        }
    }

    /// The front of the stack: the skim frame while the pointer is on this tile, else the cover.
    @ViewBuilder
    private var macFront: some View {
        #if os(macOS)
        if skim.eventID == event.id, let shown = skim.shownID, shown != event.photos.first?.id, let image = skim.images[shown] {
            Color(AlbumenTheme.line)
                .overlay {
                    PlatformImage.view(image)
                        .resizable()
                        .scaledToFill()
                        .allowsHitTesting(false)
                }
        } else {
            tileImage
        }
        #else
        tileImage
        #endif
    }

    /// Fills whatever frame the caller gives it. It never sets its own size.
    private var tileImage: some View {
        Color(AlbumenTheme.line)
            .overlay {
                if let id = event.photos.first?.id, let image = thumbs.image(for: id) {
                    PlatformImage.view(image)
                        .resizable()
                        .scaledToFill()
                        .allowsHitTesting(false)
                } else if let id = event.photos.first?.id, thumbs.isUnavailable(id) {
                    Text("Preview not saved")
                        .font(.caption2)
                        .foregroundStyle(AlbumenTheme.mute)
                        .multilineTextAlignment(.center)
                        .padding(4)
                }
            }
    }
}

struct PhotoGrid: View {
    var compact = false
    var header: AnyView? = nil
    @State private var measured = PhoneGridLayout.referenceWidth
    let photos: [LibraryPhoto]
    /// Passed through to each tile. The grid itself does not watch thumbnail
    /// updates, so a new preview does not diff the whole library.
    let thumbs: ThumbnailStore
    var board: BackupBoard? = nil
    var favoriteIDs: Set<String> = []
    var flaggedIDs: Set<String> = []
    var previewOnlyIDs: Set<String> = []
    var selected: Set<String> = []
    var transcriptSnippets: [String: TranscriptMatchSnippet] = [:]
    var emptyText = "No photos to show."
    var setKeyPhoto: ((LibraryPhoto) -> Void)?
    var removeFromPerson: ((LibraryPhoto) -> Void)?
    var togglePhoto: ((LibraryPhoto) -> Void)? = nil
    /// iPhone selection mode: a tap selects the photo instead of opening it.
    var selecting = false
    let open: (LibraryPhoto) -> Void

    private let columns = [GridItem(.adaptive(minimum: 150, maximum: 220), spacing: 14)]
    #if os(macOS)
    @ObservedObject private var sizes = MacThumbnailSize.shared
    #endif
    private var macColumns: [GridItem] {
        #if os(macOS)
        let side = CGFloat(sizes.size)
        return [GridItem(.adaptive(minimum: side, maximum: side), spacing: 14)]
        #else
        return columns
        #endif
    }

    var body: some View {
        photoScroll(compact ? PhoneGridLayout.photos(width: measured) : nil)
            .onPreferenceChange(PhoneWidthKey.self) { if compact, $0 > 0 { measured = $0 } }
    }

    private func photoScroll(_ metrics: PhoneGridLayout.Metrics?) -> some View {
        ScrollView {
            VStack(spacing: 0) {
            // Later tiles are on top by default; the header keeps its own touches.
            header
                .zIndex(1)
            PhoneWidthProbe()
            if photos.isEmpty {
                Text(emptyText)
                    .foregroundStyle(AlbumenTheme.mute)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(24)
            } else {
                LazyVGrid(
                    columns: metrics.map { m in Array(repeating: GridItem(.fixed(m.tile), spacing: m.spacing), count: m.columns) } ?? macColumns,
                    spacing: metrics?.rowSpacing ?? 16
                ) {
                    ForEach(photos) { photo in
                        Button {
                            #if os(iOS)
                            if selecting, let togglePhoto {
                                togglePhoto(photo)
                                return
                            }
                            #endif
                            open(photo)
                        } label: {
                            PhotoTile(
                                photo: photo,
                                thumbs: thumbs,
                                board: board,
                                favorite: favoriteIDs.contains(photo.id),
                                flagged: flaggedIDs.contains(photo.id),
                                previewOnly: previewOnlyIDs.contains(photo.id),
                                selected: selected.contains(photo.id),
                                transcriptSnippet: transcriptSnippets[photo.id],
                                side: metrics?.tile
                            )
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityIdentifier("tile")
                        #if os(macOS)
                        .draggable(photoDrag(photo))
                        #endif
                        .contextMenu {
                            if let togglePhoto {
                                Button(selected.contains(photo.id) ? "Deselect" : "Select") { togglePhoto(photo) }
                            }
                            if let setKeyPhoto {
                                Button("Set as Key Photo") { setKeyPhoto(photo) }
                            }
                            if let removeFromPerson {
                                Button("Remove from this Person") { removeFromPerson(photo) }
                            }
                        }
                    }
                }
                .padding(metrics == nil ? EdgeInsets(top: 20, leading: 20, bottom: 20, trailing: 20) : EdgeInsets(top: 0, leading: 0, bottom: 24, trailing: 0))
            }
            }
        }
        .background(AlbumenTheme.canvas)
    }

    private func photoDrag(_ photo: LibraryPhoto) -> String {
        if selected.contains(photo.id), selected.count > 1 {
            return selected.map { "photo:\($0)" }.joined(separator: "\n")
        }
        return "photo:\(photo.id)"
    }
}

struct PhotoTile: View {
    let photo: LibraryPhoto
    @ObservedObject var thumbs: ThumbnailStore
    private var fillValue: String {
        thumbs.image(for: photo.id) == nil ? "empty" : "filled"
    }
    var board: BackupBoard? = nil
    var favorite = false
    var flagged = false
    var previewOnly = false
    var selected = false
    var transcriptSnippet: TranscriptMatchSnippet? = nil
    /// Set on a phone: the tile is a square of exactly this size with no caption.
    var side: CGFloat? = nil
    #if os(macOS)
    @ObservedObject private var sizes = MacThumbnailSize.shared
    #endif
    private var macTileHeight: CGFloat {
        #if os(macOS)
        return CGFloat(sizes.size)
        #else
        return 120
        #endif
    }

    var body: some View {
        photoBody
            .accessibilityIdentifier(fillValue == "filled" ? "thumb-filled" : "thumb-empty")
            #if os(iOS)
            .speedGridProbe(filled: fillValue == "filled")
            #endif
    }

    private var photoBody: some View {
        VStack(spacing: 6) {
            ZStack(alignment: .topTrailing) {
                Group {
                    if let image = thumbs.image(for: photo.id) {
                        PlatformImage.view(image)
                            .resizable()
                            .scaledToFill()
                            .allowsHitTesting(false)
                    } else if MediaKind.kind(of: photo) == "video" || MediaPlayback.isVideo(name: photo.name) {
                        ZStack {
                            AlbumenTheme.line
                            Image(systemName: "play.fill")
                                .foregroundStyle(AlbumenTheme.ink)
                        }
                    } else if MediaKind.kind(of: photo) == "model3d" {
                        ZStack {
                            AlbumenTheme.line
                            Image(systemName: "cube.transparent")
                                .font(.title2)
                                .foregroundStyle(AlbumenTheme.ink)
                        }
                    } else if thumbs.isUnavailable(photo.id) {
                        ZStack {
                            AlbumenTheme.line
                            Text("Preview not saved")
                                .font(.caption2)
                                .foregroundStyle(AlbumenTheme.mute)
                                .multilineTextAlignment(.center)
                                .padding(4)
                        }
                    } else {
                        AlbumenTheme.line
                    }
                }
                .frame(width: side, height: side ?? macTileHeight)
                .frame(maxWidth: side == nil ? .infinity : nil)
                .clipped()
                .clipShape(RoundedRectangle(cornerRadius: side == nil ? 4 : 0))
                if let snippet = transcriptSnippet {
                    Text("\u{201C}\(snippet.text)\u{201D}")
                        .font(.caption2)
                        .foregroundStyle(.white)
                        .lineLimit(2)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 3)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Color.black.opacity(0.68))
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
                        .accessibilityIdentifier("transcript-snippet")
                } else {
                    MediaBadges(photo: photo)
                        .padding(6)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
                }
                if let board {
                    BackupBadge(board: board, photo: photo)
                        .padding(6)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                }
                HStack(spacing: 4) {
                    if flagged {
                        Image(systemName: "flag.fill")
                            .font(.caption)
                            .foregroundStyle(Color(red: 0.95, green: 0.62, blue: 0.28))
                    }
                    if favorite {
                        Image(systemName: "heart.fill")
                            .font(.caption)
                            .foregroundStyle(Color(red: 0.86, green: 0.35, blue: 0.38))
                    }
                }
                .padding(6)
                if previewOnly {
                    Circle()
                        .fill(AlbumenTheme.mute.opacity(0.9))
                        .frame(width: 7, height: 7)
                        .padding(6)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
                }
            }
            if side == nil {
                Text(photo.stamp)
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .lineLimit(1)
            }
        }
        .frame(width: side, height: side)
        .overlay(
            RoundedRectangle(cornerRadius: 4)
                .stroke(selected ? AlbumenTheme.select : Color.clear, lineWidth: 2)
        )
        .task(id: photo.id) {
            await thumbs.loadThumb(photo)
        }
    }
}

/// A small line on the Mac: how far the read-only fingerprint index of the library has come.

/// One quiet line: the connection note, or how far the library check has come, or a short count.
struct PhoneStatusLine: View {
    @ObservedObject var model: LibraryModel
    @ObservedObject var board: BackupBoard

    var body: some View {
        let percent: Int? = {
            guard let index = board.index, !index.complete else { return nil }
            return index.percent
        }()
        let text = PhoneStatusText.line(
            connection: model.connectionPill,
            access: board.access,
            indexPercent: percent,
            counts: board.counts,
            photoCount: model.photos.count
        )
        #if os(iOS)
        let notice: BackupNotice? = model.pairedDevice != nil
            ? BackupNotice.library(record: board.phoneBackup, counts: board.counts)
            : nil
        let isBackupCountsSummary = model.connectionPill.isEmpty
            && board.access == .allowed
            && percent == nil
            && board.counts.phoneTotal > 0
        if text != nil || notice != nil {
            VStack(spacing: 4) {
                if let text, !(notice != nil && isBackupCountsSummary) {
                    Button {
                        if !model.connectionPill.isEmpty {
                            model.showConnectionDetail = true
                            model.refreshPreviewCacheSize()
                        }
                    } label: {
                        Text(text)
                            .font(.caption)
                            .foregroundStyle(AlbumenTheme.mute)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    if let percent {
                        ProgressView(value: Double(percent), total: 100)
                            .tint(AlbumenTheme.mute)
                    }
                }
                if let notice {
                    BackupNoticeButton(
                        model: model,
                        notice: notice,
                        identifier: "library-backup-notice"
                    )
                }
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 8)
        }
        #else
        if let text {
            VStack(spacing: 4) {
                Button {
                    if !model.connectionPill.isEmpty {
                        model.showConnectionDetail = true
                        model.refreshPreviewCacheSize()
                    }
                } label: {
                    Text(text)
                        .font(.caption)
                        .foregroundStyle(AlbumenTheme.mute)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                if let percent {
                    ProgressView(value: Double(percent), total: 100)
                        .tint(AlbumenTheme.mute)
                }
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 8)
        }
        #endif
    }
}


struct FingerprintStatusLine: View {
    @ObservedObject var watch: FingerprintWatch

    var body: some View {
        if let progress = watch.progress {
            Text(progress.macLine)
                .font(.caption)
                .foregroundStyle(AlbumenTheme.mute)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

#if os(iOS)
/// One compact, full-width backup notice that opens the Upload Queue screen.
struct BackupQueueRequest: Identifiable {
    let id = UUID()
    let detail: String?
}

struct BackupQueueOpener {
    let open: (String?) -> Void
}

private struct BackupQueueOpenerKey: EnvironmentKey {
    static let defaultValue: BackupQueueOpener? = nil
}

extension EnvironmentValues {
    var openBackupQueue: BackupQueueOpener? {
        get { self[BackupQueueOpenerKey.self] }
        set { self[BackupQueueOpenerKey.self] = newValue }
    }
}

/// The screen owns the sheet, so finishing a backup can hide its notice
/// without closing the Upload Queue the person is reading.
struct BackupQueueHost: ViewModifier {
    let model: LibraryModel
    @State private var request: BackupQueueRequest?

    func body(content: Content) -> some View {
        content
            .environment(\.openBackupQueue, BackupQueueOpener { detail in
                request = BackupQueueRequest(detail: detail)
            })
            .sheet(item: $request) { request in
                UploadQueueScreen(model: model, selectedPhotoDetail: request.detail)
            }
    }
}

extension View {
    func backupQueueHost(model: LibraryModel) -> some View {
        modifier(BackupQueueHost(model: model))
    }
}

struct BackupNoticeButton: View {
    @Environment(\.openBackupQueue) private var openBackupQueue
    @ObservedObject var model: LibraryModel
    let notice: BackupNotice
    let identifier: String
    var centered: Bool = false
    var tint: Color? = nil
    var autoOpenFromEnvironment: Bool = false
    var selectedPhotoDetail: String? = nil
    /// Show the same line, but let taps on the words pass through; only the
    /// chevron is the button, with a small hit area.
    var compactAction: Bool = false

    private static let warningColor = Color(red: 0.95, green: 0.72, blue: 0.32)

    private var foreground: Color {
        if notice.isWarning { return Self.warningColor }
        return tint ?? AlbumenTheme.mute
    }

    var body: some View {
        Group {
            if compactAction {
                compactBody
            } else {
                fullButton
            }
        }
        .accessibilityIdentifier(identifier)
        .accessibilityHint("Opens the upload queue")
        .onAppear {
            guard autoOpenFromEnvironment else { return }
            // Verification only: open the queue when a launch asks for it.
            if ProcessInfo.processInfo.environment["ALBUMEN_OPEN_SHEET"] == "upload-queue" {
                openQueue()
            }
        }
    }

    private var compactBody: some View {
        HStack(spacing: 6) {
            if centered { Spacer(minLength: 0) }
            Image(systemName: notice.symbol)
                .font(.caption.weight(.medium))
                .accessibilityHidden(true)
                .allowsHitTesting(false)
            Text(notice.text)
                .font(.caption)
                .multilineTextAlignment(centered ? .center : .leading)
                .fixedSize(horizontal: false, vertical: true)
                .allowsHitTesting(false)
            Button {
                openQueue()
            } label: {
                Image(systemName: "chevron.right")
                    .font(.caption2.weight(.semibold))
                    .opacity(0.8)
                    .frame(width: 28, height: 28)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(notice.text)
            .viewerControl()
            if centered { Spacer(minLength: 0) }
        }
        .foregroundStyle(foreground)
        .frame(maxWidth: .infinity, minHeight: 32, alignment: centered ? .center : .leading)
        .allowsHitTesting(true)
        .background(Color.clear.allowsHitTesting(false))
    }

    private var fullButton: some View {
        Button {
            openQueue()
        } label: {
            HStack(spacing: 6) {
                if centered { Spacer(minLength: 0) }
                Image(systemName: notice.symbol)
                    .font(.caption.weight(.medium))
                    .accessibilityHidden(true)
                Text(notice.text)
                    .font(.caption)
                    .multilineTextAlignment(centered ? .center : .leading)
                    .fixedSize(horizontal: false, vertical: true)
                if !centered { Spacer(minLength: 8) }
                Image(systemName: "chevron.right")
                    .font(.caption2.weight(.semibold))
                    .opacity(0.8)
                    .accessibilityHidden(true)
                if centered { Spacer(minLength: 0) }
            }
            .foregroundStyle(foreground)
            .frame(maxWidth: .infinity, minHeight: 32, alignment: centered ? .center : .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private func openQueue() {
        openBackupQueue?.open(selectedPhotoDetail)
    }

}
#endif

/// One badge per item. Colour is never the only signal: each status has its own symbol and its own words for VoiceOver.
struct BackupBadge: View {
    @ObservedObject var board: BackupBoard
    let photo: LibraryPhoto

    var body: some View {
        if let status = board.tileBadge(for: photo) {
            Image(systemName: status.symbol)
                .font(.caption2.weight(.semibold))
                .foregroundStyle(BackupBadge.tint(status))
                .padding(4)
                .background(Color.black.opacity(0.55), in: Circle())
                .accessibilityLabel(status.title)
        }
    }

    static func tint(_ status: BackupStatus) -> Color {
        switch status {
        case .backedUp: return Color(red: 0.45, green: 0.78, blue: 0.55)
        case .onlyOnPhone: return Color(red: 0.95, green: 0.72, blue: 0.32)
        case .onMacOnly: return AlbumenTheme.ink
        case .checking, .iCloudOnly: return AlbumenTheme.mute
        }
    }
}

/// The summary line and its filter chips. Tap a chip to see only those items; tap it again to see everything.
struct BackupSummaryBar: View {
    @ObservedObject var model: LibraryModel
    @ObservedObject var board: BackupBoard

    private let order: [BackupStatus] = [.onlyOnPhone, .backedUp, .onMacOnly, .checking, .iCloudOnly]

    #if os(iOS)
    private var libraryNotice: BackupNotice? {
        guard model.pairedDevice != nil else { return nil }
        return BackupNotice.library(record: board.phoneBackup, counts: board.counts)
    }
    #endif

    var body: some View {
        switch board.access {
        case .askable:
            Button("Show this iPhone's photos here") { model.requestPhoneAccess?() }
                .font(.caption)
                .buttonStyle(.bordered)
                .padding(.horizontal, 16)
                .padding(.bottom, 8)
        case .denied:
            VStack(alignment: .leading, spacing: 4) {
                Text("Allow Photos access in Settings to see which photos on this iPhone are backed up.")
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                #if os(iOS)
                if let notice = libraryNotice {
                    BackupNoticeButton(
                        model: model,
                        notice: notice,
                        identifier: "library-backup-summary"
                    )
                }
                #endif
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 8)
        case .allowed where board.counts.phoneTotal > 0:
            VStack(alignment: .leading, spacing: 6) {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(order, id: \.self) { status in
                            if board.counts.count(status) > 0 || model.backupFilter == status {
                                Button { model.toggleBackupFilter(status) } label: {
                                    Label("\(status.chipTitle) \(PhotoCountText.grouped(board.counts.count(status)))", systemImage: status.symbol)
                                        .font(.caption)
                                }
                                .buttonStyle(.bordered)
                                .tint(model.backupFilter == status ? AlbumenTheme.select : AlbumenTheme.mute)
                            }
                        }
                    }
                }
                #if os(iOS)
                if model.backupFilter == nil, let notice = libraryNotice {
                    BackupNoticeButton(
                        model: model,
                        notice: notice,
                        identifier: "library-backup-summary"
                    )
                } else {
                    Text(line)
                        .font(.caption)
                        .foregroundStyle(AlbumenTheme.mute)
                        .fixedSize(horizontal: false, vertical: true)
                }
                #else
                Text(line)
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .fixedSize(horizontal: false, vertical: true)
                #endif
                if let line = board.index?.phoneLine {
                    Text(line)
                        .font(.caption.weight(.medium))
                        .foregroundStyle(AlbumenTheme.ink)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if !board.note.isEmpty {
                    Text(board.note)
                        .font(.caption)
                        .foregroundStyle(AlbumenTheme.mute)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 16)
            .padding(.bottom, 8)
        default:
            #if os(iOS)
            if let notice = libraryNotice {
                BackupNoticeButton(
                    model: model,
                    notice: notice,
                    identifier: "library-backup-summary"
                )
                .padding(.horizontal, 16)
                .padding(.bottom, 8)
            }
            #else
            EmptyView()
            #endif
        }
    }

    private var line: String {
        if let status = model.backupFilter {
            return "\(status.title). \(status.detail) Tap the chip again to see everything."
        }
        return board.counts.summaryLine
    }
}

/// The viewer's one-line answer to "is this safe?".
struct BackupCaption: View {
    @ObservedObject var board: BackupBoard
    let photo: LibraryPhoto
    var model: LibraryModel? = nil
    /// In the viewer the words pass taps through to the side tap zones, and
    /// only the small chevron opens the upload queue.
    var passesTapsThrough: Bool = false

    var body: some View {
        if let status = board.badge(for: photo) {
            let item = photo.assetLocalID == nil ? nil : board.phoneBackup.items[photo.id]
            #if os(iOS)
            if let model {
                let notice = BackupNotice.viewer(
                    status: status,
                    item: item,
                    record: board.phoneBackup
                )
                let tint = (status == .onlyOnPhone && item == .backedUp)
                    ? BackupBadge.tint(.backedUp)
                    : BackupBadge.tint(status)
                let words = PhoneBackupLabel.caption(
                    status: status,
                    item: item,
                    automatic: board.phoneBackup.automatic,
                    problem: board.phoneBackup.problem
                )
                BackupNoticeButton(
                    model: model,
                    notice: notice,
                    identifier: "viewer-backup-notice",
                    centered: true,
                    tint: tint,
                    selectedPhotoDetail: "\(words.title). \(words.detail)",
                    compactAction: passesTapsThrough
                )
                .padding(.horizontal, 16)
            } else {
                captionLabel(status: status, item: item)
            }
            #else
            captionLabel(status: status, item: item)
            #endif
        }
    }

    private func captionLabel(status: BackupStatus, item: PhoneBackupItemState?) -> some View {
        let words = PhoneBackupLabel.caption(
            status: status,
            item: item,
            automatic: board.phoneBackup.automatic,
            problem: board.phoneBackup.problem
        )
        return Label("\(words.title). \(words.detail)", systemImage: status.symbol)
            .font(.caption)
            .foregroundStyle(BackupBadge.tint(status))
            .multilineTextAlignment(.center)
            .padding(.horizontal, 16)
    }
}

struct MediaBadges: View {
    let photo: LibraryPhoto

    var body: some View {
        HStack(spacing: 4) {
            ForEach(badges, id: \.self) { symbol in
                Image(systemName: symbol)
                    .font(.caption2)
                    .foregroundStyle(AlbumenTheme.ink)
                    .padding(4)
                    .background(Color.black.opacity(0.45), in: Capsule())
            }
        }
    }

    private var badges: [String] {
        var symbols: [String] = []
        for tag in photo.mediaTypes {
            let symbol: String
            switch tag {
            case "videos": symbol = "play.fill"
            case "slomo": symbol = "slowmo"
            case "panoramas": symbol = "pano"
            case "live_photos": symbol = "livephoto"
            case "raw": symbol = "camera.aperture"
            case "spatial_3d": symbol = "cube.transparent"
            default: continue
            }
            if !symbols.contains(symbol) { symbols.append(symbol) }
            if symbols.count == 3 { break }
        }
        return symbols
    }
}

struct SpatialStage: View {
    let photo: LibraryPhoto
    let sha256: String?
    let fileURL: URL?

    var body: some View {
        VStack(spacing: 16) {
            if SpatialPreview.showsScene(photo.name), let fileURL, let scene = try? SCNScene(url: fileURL, options: nil) {
                SceneView(scene: scene, options: [.allowsCameraControl, .autoenablesDefaultLighting])
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .clipShape(RoundedRectangle(cornerRadius: 8))
            } else {
                VStack(spacing: 10) {
                    Image(systemName: "cube.transparent")
                        .font(.largeTitle)
                        .foregroundStyle(AlbumenTheme.ink)
                    Text(photo.name)
                        .font(.headline)
                        .foregroundStyle(AlbumenTheme.ink)
                    Text(photo.id)
                        .font(.caption.monospaced())
                        .foregroundStyle(AlbumenTheme.mute)
                        .textSelection(.enabled)
                        .multilineTextAlignment(.center)
                    if let sha256, !sha256.isEmpty {
                        Text(sha256)
                            .font(.caption2.monospaced())
                            .foregroundStyle(AlbumenTheme.mute)
                            .textSelection(.enabled)
                    }
                }
                .padding(24)
                .frame(maxWidth: 520)
                .background(AlbumenTheme.line.opacity(0.45), in: RoundedRectangle(cornerRadius: 12))
            }
            if let fileURL {
                HStack(spacing: 12) {
                    #if os(macOS)
                    Button("Open in Default App") { NSWorkspace.shared.open(fileURL) }
                        .buttonStyle(.bordered)
                    Button("Reveal in Finder") { NSWorkspace.shared.activateFileViewerSelecting([fileURL]) }
                        .buttonStyle(.bordered)
                    #else
                    Button("Open in Default App") { UIApplication.shared.open(fileURL) }
                        .buttonStyle(.bordered)
                        .viewerControl()
                    #endif
                }
            }
        }
    }
}

extension View {
    /// Marks an interactive viewer control so the iPhone viewer's tap layer
    /// leaves touches on it to the control itself.
    @ViewBuilder
    func viewerControl() -> some View {
        #if os(iOS)
        background { ViewerControlFrame().allowsHitTesting(false).accessibilityHidden(true) }
        #else
        self
        #endif
    }
}

struct PhotoViewer: View {
    @ObservedObject var model: LibraryModel
    @State private var full: CGImage?
    @State private var edited: CGImage?
    @State private var showOriginal = false
    @State private var showInfo = false
    @State private var report: SidecarReport?
    @State private var zoom = ViewerZoom()
    /// A Live Photo still plays its paired movie while this is on.
    @State private var playLive = false
    /// On iPhone a movie fills the whole viewer and the controls float over it.
    /// A tap on the movie hides them, and the next tap brings them back.
    @State private var chrome = ViewerChrome()
    /// True while the viewer stays open, so moving to the next photo keeps
    /// the controls hidden when the person hid them.
    @State private var viewerWasOpen = false

    private var list: [LibraryPhoto] { model.viewerList }

    private var index: Int {
        guard let current = model.viewer else { return 0 }
        // Match by id. The photo the viewer holds can differ in other fields
        // from its entry in the list (a refreshed copy), and an equality miss
        // used to read as position 0, so next went back to the second photo.
        if let same = list.firstIndex(of: current) { return same }
        // A refreshed copy of the same photo can differ in other fields.
        return list.firstIndex(where: { $0.id == current.id }) ?? 0
    }

    var body: some View {
        #if os(iOS)
        backupNoticeHostContent.backupQueueHost(model: model)
        #else
        backupNoticeHostContent
        #endif
    }

    private var backupNoticeHostContent: some View {
        Group {
            #if os(iOS)
            if immersiveMovie {
                immersiveBody
            } else {
                stackedBody
            }
            #else
            stackedBody
            #endif
        }
        .task(id: model.viewer?.id) {
            zoom = ViewerZoom()
            if !viewerWasOpen { chrome.show() }
            viewerWasOpen = model.viewer != nil
            full = nil
            edited = nil
            showOriginal = false
            playLive = false
            report = nil
            guard let current = model.viewer else { return }
            let opened = Date()
            if MediaKind.kind(of: current) != "video", MediaKind.kind(of: current) != "model3d",
               !MediaPlayback.isVideo(name: current.name) {
                full = await model.thumbs.fullImage(current)
            }
            if ProcessInfo.processInfo.environment["ALBUMEN_VIEWER_TIMING"] != nil {
                let elapsed = Date().timeIntervalSince(opened)
                let pixels = full.map { "\($0.width)x\($0.height)" } ?? "none"
                let line = String(format: "VIEWER SWAP %.2fs pixels=%@\n", elapsed, pixels)
                if let dir = PreviewStore.standard()?.directory {
                    let url = dir.appendingPathComponent("viewer-timing.log")
                    if let handle = try? FileHandle(forWritingTo: url) {
                        handle.seekToEndOfFile()
                        handle.write(Data(line.utf8))
                        try? handle.close()
                    } else {
                        try? Data(line.utf8).write(to: url)
                    }
                }
            }
            report = await model.sidecarReport(for: current)
            if let full, let report, model.viewer?.id == current.id {
                edited = await model.renderedEdit(photo: current, report: report, original: full)
            }
        }
        .sheet(isPresented: $showInfo) {
            if let current = model.viewer {
                PhotoInspector(photo: current, report: report, model: model)
            }
        }
    }

    private var stackedBody: some View {
        #if os(iOS)
        photoStage
        #else
        ZStack {
            Color.black.ignoresSafeArea()
            VStack(spacing: 12) {
                topControls
                Spacer()
                viewerBody
                Spacer()
                viewerCaption
            }
            .padding(16)
            if zoom.allowsPaging {
                pagingButtons
            }
        }
        #endif
    }

    #if os(iOS)
    /// The iPhone photo viewer. The photo fills the whole screen, aspect-fit
    /// and edge to edge, and the controls float over it. A single tap in the
    /// middle hides every control for a clean full-screen view, and the next
    /// middle tap brings them back. The side zones stay live while hidden.
    private var photoStage: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            viewerBody
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .ignoresSafeArea()
        }
        .overlay(alignment: .top) {
            if chrome.visible {
                topControls
                    .padding(.horizontal, 16)
                    .padding(.top, 8)
                    .transition(.opacity)
            }
        }
        .overlay(alignment: .bottom) {
            if chrome.visible {
                VStack(spacing: 6) {
                    viewerCaption
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 8)
                .transition(.opacity)
            }
        }
        .overlay {
            if chrome.visible, zoom.allowsPaging {
                pagingButtons
                    .transition(.opacity)
            }
        }
        .overlay {
            // Invisible anchors at the middle of each side zone. They stay in
            // the accessibility tree while the controls are hidden, so a test
            // can aim at a side zone in landscape, where normalized screen
            // coordinates do not follow the rotation.
            GeometryReader { geo in
                let side = ViewerTapZones.sideWidth(for: geo.size.width)
                Color.clear
                    .frame(width: 2, height: 2)
                    .position(x: side / 2, y: geo.size.height / 2)
                    .accessibilityElement()
                    .accessibilityIdentifier("viewer-previous-zone")
                Color.clear
                    .frame(width: 2, height: 2)
                    .position(x: geo.size.width - side / 2, y: geo.size.height / 2)
                    .accessibilityElement()
                    .accessibilityIdentifier("viewer-next-zone")
            }
            .allowsHitTesting(false)
        }
        .background {
            ViewerTapRouter(
                zoomed: zoom.scale > ViewerZoom.zoomedThreshold,
                reservesPlayerBar: false,
                onNavigate: { delta in step(delta) },
                onCenterTap: { chrome.toggle() }
            )
            .ignoresSafeArea()
        }
        .overlay { positionAnchor }
        .animation(.easeInOut(duration: 0.2), value: chrome.visible)
        .statusBarHidden(!chrome.visible)
        .persistentSystemOverlays(chrome.visible ? .automatic : .hidden)
    }

    /// The item position, readable by tests for every item type, also while
    /// the controls are hidden.
    private var positionAnchor: some View {
        Color.clear
            .frame(width: 1, height: 1)
            .accessibilityElement()
            .accessibilityIdentifier("viewer-position")
            .accessibilityValue("\(index + 1) of \(max(list.count, 1))")
            .allowsHitTesting(false)
    }

    #endif

    /// Verification only: keeps a photo in its loading state when a launch asks for it.
    private var holdLoading: Bool {
        ProcessInfo.processInfo.environment["ALBUMEN_VIEWER_HOLD_LOADING"] == "1"
    }

    /// Name, date, position, backup state, and notes under the picture.
    @ViewBuilder
    private var viewerCaption: some View {
        if let current = model.viewer {
            Text("\(current.name)  ·  \(ViewerCaptureStamp.text(name: current.name, date: current.date, sidecarDate: report?.restoredDate))  ·  \(index + 1) of \(max(list.count, 1))")
                .font(.callout)
                .foregroundStyle(AlbumenTheme.ink)
                .allowsHitTesting(false)
            BackupCaption(board: model.backup, photo: current, model: model, passesTapsThrough: true)
            if edited != nil {
                Text(showOriginal
                    ? "Untouched original. The file was not changed."
                    : "Edit from the sidecar. The original file is unchanged.")
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                .allowsHitTesting(false)
            }
            if full == nil, model.previewOnly(current) {
                Text(ConnectionCopy.originalInline(model.libraryHostName))
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .multilineTextAlignment(.center)
                    .allowsHitTesting(false)
            }
        }
    }

    #if os(iOS)
    /// The caption and backup line, drawn by the movie player in the same
    /// bottom stack as its play bar or failure message, so they sit above it
    /// whatever its height (a wrapped failure, or large Dynamic Type text).
    private var immersiveCaption: some View {
        VStack(spacing: 6) {
            viewerCaption
        }
        .padding(.horizontal, 16)
    }

    /// True when the iPhone viewer is showing a movie (or a Live Photo movie)
    /// that can play, so the movie can fill the screen with the controls over it.
    private var immersiveMovie: Bool {
        guard let current = model.viewer else { return false }
        if playLive, model.thumbs.liveMovieSource(for: current, in: model.photos) != nil {
            return true
        }
        guard MediaPlayback.wantsPlayer(kind: MediaKind.kind(of: current), name: current.name),
              MediaPlayback.canPlay(name: current.name)
        else { return false }
        return model.thumbs.mediaSource(for: current) != nil
    }

    /// The movie fills the viewer edge to edge, including under the status bar
    /// and the home indicator. The controls, arrows, caption, and backup line
    /// float over it inside the safe area, on a soft gradient so they stay
    /// readable, and never take space away from the movie.
    private var immersiveBody: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            viewerBody
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        // Each piece of chrome is an overlay sized to its own content, so the
        // empty space between them still passes taps and swipes to the movie.
        .overlay {
            if chrome.visible {
                VStack(spacing: 0) {
                    LinearGradient(
                        colors: [Color.black.opacity(0.55), Color.black.opacity(0)],
                        startPoint: .top,
                        endPoint: .bottom
                    )
                    .frame(height: 110)
                    Spacer(minLength: 0)
                }
                .ignoresSafeArea()
                .allowsHitTesting(false)
                .transition(.opacity)
            }
        }
        .overlay(alignment: .top) {
            if chrome.visible {
                topControls
                    .padding(.horizontal, 16)
                    .padding(.top, 8)
                    .transition(.opacity)
            }
        }
        .overlay {
            if zoom.allowsPaging {
                // Kept in place while hidden so the arrows stay reachable to UI tests; only the drawing fades.
                pagingButtons
                    .opacity(chrome.visible ? 1 : 0.02)
            }
        }
        .background {
            ViewerTapRouter(
                zoomed: false,
                reservesPlayerBar: true,
                onNavigate: { delta in step(delta) },
                onCenterTap: { chrome.toggle() }
            )
            .ignoresSafeArea()
        }
        .overlay { positionAnchor }
        .animation(.easeInOut(duration: 0.2), value: chrome.visible)
        .statusBarHidden(!chrome.visible)
    }
#endif

    private var pagingButtons: some View {
        HStack {
            Button { step(-1) } label: {
                Image(systemName: "chevron.left")
                    .font(.title)
                    .padding()
            }
            .buttonStyle(.plain)
            .keyboardShortcut(.leftArrow, modifiers: [])
            .accessibilityLabel("Previous photo")
            .accessibilityIdentifier("viewer-previous")
            #if os(iOS)
            // The glyph stays small. Touches pass through to the photo, whose
            // side zones are the real hit area, so pinch and swipe still work.
            .allowsHitTesting(false)
            #endif
            Spacer()
            Button { step(1) } label: {
                Image(systemName: "chevron.right")
                    .font(.title)
                    .padding()
            }
            .buttonStyle(.plain)
            .keyboardShortcut(.rightArrow, modifiers: [])
            .accessibilityLabel("Next photo")
            .accessibilityIdentifier("viewer-next")
            #if os(iOS)
            .allowsHitTesting(false)
            #endif
        }
        .foregroundStyle(.white)
        .padding(.horizontal, 8)
    }

    private var topControls: some View {
        ViewThatFits(in: .horizontal) {
            controlsRow
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    Spacer()
                    closeButton
                }
                controlsRow
            }
        }
    }

    private var closeButton: some View {
        Button("Close") { model.viewer = nil }
            .keyboardShortcut(.escape, modifiers: [])
            .buttonStyle(.bordered)
            #if os(iOS)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
            .viewerControl()
            #endif
    }

    private var controlsRow: some View {
        HStack {
            if let current = model.viewer {
                Button {
                    showInfo = true
                } label: {
                    Image(systemName: "info.circle")
                }
                .buttonStyle(.bordered)
                .help("Info")
                .accessibilityIdentifier("viewer-info")
                #if os(iOS)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
                .viewerControl()
                #endif
                if edited != nil {
                    Button(showOriginal ? "Show edit" : "Show original") {
                        showOriginal.toggle()
                    }
                    .buttonStyle(.bordered)
                    .help(showOriginal
                        ? "Show the crop and rotation from the sidecar"
                        : "Show the untouched original")
                    .viewerControl()
                }
                if current.mediaTypes.contains("live_photos"),
                   model.thumbs.liveMovieSource(for: current, in: model.photos) != nil {
                    liveButton(current)
                }
                if current.assetLocalID == nil || model.browsingPhonePhotos {
                    markControls(current)
                }
            }
            Spacer()
            closeButton
        }
    }

    @ViewBuilder
    private var viewerBody: some View {
        if let current = model.viewer, MediaKind.kind(of: current) == "model3d" {
            SpatialStage(photo: current, sha256: report?.sha256, fileURL: current.fileURL)
                .padding(.horizontal, 24)
        } else if let current = model.viewer,
                  MediaPlayback.wantsPlayer(kind: MediaKind.kind(of: current), name: current.name) {
            videoBody(current)
        } else if playLive, let current = model.viewer,
                  let source = model.thumbs.liveMovieSource(for: current, in: model.photos) {
            liveMovieBody(source, poster: displayImage ?? model.thumbs.image(for: current.id))
        } else if let current = model.viewer, let image = displayImage ?? model.thumbs.image(for: current.id), !holdLoading {
            #if os(iOS)
            ZoomableImage(image: image, zoomScale: $zoom.scale,
                          fullPhotoID: SpeedProbe.enabled && full != nil ? current.id : nil,
                          photoID: current.id)
                // Keep one scroll view while the photo changes. Rebuilding it on
                // every step dropped the second tap of a quick double tap on a side.
                .accessibilityIdentifier(full == nil ? "viewer-thumb" : "viewer-preview")
                .accessibilityValue("\(image.width)x\(image.height) · \(index + 1) of \(max(list.count, 1))")
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .simultaneousGesture(
                    DragGesture(minimumDistance: 24).onEnded { drag in
                        let delta = PageSwipe.step(
                            dx: drag.translation.width,
                            dy: drag.translation.height,
                            allowsPaging: zoom.allowsPaging
                        )
                        if delta != 0 { step(delta) }
                        if zoom.allowsPaging, drag.translation.height > 90,
                           drag.translation.height > abs(drag.translation.width) * 1.5 {
                            model.viewer = nil
                        }
                    }
                )
            #else
            PlatformImage.view(image)
                .resizable()
                .scaledToFit()
                .padding(.horizontal, 48)
            #endif
        } else {
            ProgressView()
                .accessibilityIdentifier("viewer-loading")
        }
    }

    @ViewBuilder
    private func liveMovieBody(_ source: MediaSource, poster: CGImage?) -> some View {
        #if os(iOS)
        PhoneVideoView(
            source: source,
            poster: poster,
            chromeVisible: chrome.visible,
            onToggleChrome: { chrome.toggle() },
            onSwipe: { delta in
                step(delta)
            }
        ) {
            immersiveCaption
        }
        #else
        LibraryPlayer(source: source)
            .padding(.horizontal, 24)
        #endif
    }

    private func liveButton(_ current: LibraryPhoto) -> some View {
        Button {
            playLive.toggle()
        } label: {
            Image(systemName: playLive ? "livephoto.slash" : "livephoto")
        }
        .buttonStyle(.bordered)
        .accessibilityLabel(playLive ? "Show still" : "Play Live Photo")
        .viewerControl()
    }

    @ViewBuilder
    private func videoBody(_ current: LibraryPhoto) -> some View {
        if !MediaPlayback.canPlay(name: current.name) {
            VStack(spacing: 12) {
                if let still = model.thumbs.image(for: current.id) {
                    PlatformImage.view(still)
                        .resizable()
                        .scaledToFit()
                }
                Text(VideoCopy.unsupported)
                    .font(.callout)
                    .foregroundStyle(AlbumenTheme.ink)
                    .multilineTextAlignment(.center)
            }
            .padding(.horizontal, 24)
        } else if let source = model.thumbs.mediaSource(for: current) {
            #if os(iOS)
            PhoneVideoView(
                source: source,
                poster: model.thumbs.image(for: current.id),
                chromeVisible: chrome.visible,
                onToggleChrome: { chrome.toggle() },
                onSwipe: { delta in
                    step(delta)
                },
                jump: model.transcriptJump?.photoID == current.id ? model.transcriptJump : nil
            ) {
                immersiveCaption
            }
            .id(current.id)
            #else
            LibraryPlayer(source: source)
                .id(current.id)
                .padding(.horizontal, 24)
            #endif
        } else {
            Text(current.assetLocalID == nil ? VideoCopy.macUnreachable : VideoCopy.phoneUnavailable)
                .font(.callout)
                .foregroundStyle(AlbumenTheme.ink)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 24)
        }
    }

    private var displayImage: CGImage? {
        if showOriginal { return full }
        return edited ?? full
    }

    private func markControls(_ photo: LibraryPhoto) -> some View {
        HStack(spacing: 4) {
            Button {
                Task { await model.toggleFavorite(photo) }
            } label: {
                Image(systemName: model.isFavorite(photo) ? "heart.fill" : "heart")
            }
            .buttonStyle(.bordered)
            #if os(iOS)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
            .viewerControl()
            #endif
            Button {
                Task { await model.toggleFlag(photo) }
            } label: {
                Image(systemName: model.isFlagged(photo) ? "flag.fill" : "flag")
            }
            .buttonStyle(.bordered)
            .help("Flag")
            #if os(iOS)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
            .viewerControl()
            #endif
            ForEach(1...5, id: \.self) { star in
                Button {
                    Task { await model.setRating(photo, star) }
                } label: {
                    Image(systemName: star <= model.rating(of: photo) ? "star.fill" : "star")
                }
                .buttonStyle(.plain)
                .foregroundStyle(Color(red: 0.86, green: 0.74, blue: 0.42))
                .accessibilityIdentifier("viewer-rating-\(star)")
                #if os(iOS)
                .padding(.horizontal, 4)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
                .viewerControl()
                #endif
            }
        }
    }

    private func step(_ delta: Int) {
        guard !list.isEmpty else { return }
        let next = (index + delta + list.count) % list.count
        model.transcriptJump = nil
        model.viewer = list[next]
        full = nil
        report = nil
        zoom = ViewerZoom()
    }
}

#if os(iOS)
/// A photo in a UIScrollView: pinch to zoom, double tap to zoom in and back,
/// drag to pan while zoomed. The image given is drawn at its own resolution,
/// so zooming shows the pixels of the original when it has loaded.
struct ZoomableImage: UIViewRepresentable {
    let image: CGImage
    @Binding var zoomScale: CGFloat
    var fullPhotoID: String? = nil
    /// Which photo the image belongs to. A new image for the same photo (the
    /// full preview replacing the thumbnail, or an edit) keeps the zoom.
    var photoID: String = ""

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    /// Take the whole space the viewer offers, not the image's own size, so
    /// the side tap zones span the full screen in both orientations.
    func sizeThatFits(_ proposal: ProposedViewSize, uiView: ZoomScrollView, context: Context) -> CGSize? {
        CGSize(width: proposal.width ?? uiView.bounds.width, height: proposal.height ?? uiView.bounds.height)
    }

    func makeUIView(context: Context) -> ZoomScrollView {
        let view = ZoomScrollView()
        view.delegate = context.coordinator
        let tap = UITapGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.doubleTap(_:)))
        tap.numberOfTapsRequired = 2
        tap.delegate = context.coordinator
        view.addGestureRecognizer(tap)
        view.show(image, photoID: photoID)
        if let fullPhotoID { SpeedProbe.shared.fullPhotoShown(fullPhotoID, width: image.width, height: image.height) }
        return view
    }

    func updateUIView(_ view: ZoomScrollView, context: Context) {
        context.coordinator.parent = self
        view.show(image, photoID: photoID)
        if let fullPhotoID { SpeedProbe.shared.fullPhotoShown(fullPhotoID, width: image.width, height: image.height) }
    }

    final class Coordinator: NSObject, UIScrollViewDelegate, UIGestureRecognizerDelegate {
        var parent: ZoomableImage

        init(_ parent: ZoomableImage) { self.parent = parent }

        func viewForZooming(in scrollView: UIScrollView) -> UIView? {
            (scrollView as? ZoomScrollView)?.imageView
        }

        func scrollViewDidZoom(_ scrollView: UIScrollView) {
            scrollView.setNeedsLayout()
            let scale = scrollView.zoomScale
            if parent.zoomScale != scale {
                parent.zoomScale = scale
            }
        }

        /// Visible x of the tap, measured from the left edge of the viewer.
        private func visibleX(_ recognizer: UITapGestureRecognizer, in view: ZoomScrollView) -> CGFloat {
            recognizer.location(in: view).x - view.bounds.origin.x
        }

        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            true
        }

        @objc func doubleTap(_ recognizer: UITapGestureRecognizer) {
            guard let view = recognizer.view as? ZoomScrollView else { return }
            let zoomed = view.zoomScale > ViewerZoom.zoomedThreshold
            let decision = ViewerTapZones.action(
                x: visibleX(recognizer, in: view),
                width: view.bounds.width,
                tapCount: 2,
                zoomed: zoomed
            )
            // A side double tap while fitted is two navigation taps, already
            // handled one by one. It never zooms.
            guard decision == .zoom else { return }
            applyDoubleTap(to: view, point: recognizer.location(in: view.imageView))
        }

        func applyDoubleTap(to view: ZoomScrollView, point: CGPoint) {
            let target = ViewerZoom.doubleTapScale(
                current: view.zoomScale,
                fitSize: view.fitSize,
                viewSize: view.bounds.size,
                maxScale: view.maximumZoomScale
            )
            if target <= ViewerZoom.fitScale {
                view.setZoomScale(ViewerZoom.fitScale, animated: true)
                return
            }
            let size = CGSize(width: view.bounds.width / target, height: view.bounds.height / target)
            view.zoom(
                to: CGRect(x: point.x - size.width / 2, y: point.y - size.height / 2, width: size.width, height: size.height),
                animated: true
            )
        }
    }
}

final class ZoomScrollView: UIScrollView {
    let imageView = UIImageView()
    private(set) var fitSize = CGSize.zero
    private var shown: CGImage?
    private var shownPhotoID: String?
    private var laidOut = CGSize.zero

    init() {
        super.init(frame: .zero)
        backgroundColor = .black
        showsHorizontalScrollIndicator = false
        showsVerticalScrollIndicator = false
        contentInsetAdjustmentBehavior = .never
        bouncesZoom = true
        decelerationRate = .fast
        minimumZoomScale = ViewerZoom.fitScale
        imageView.contentMode = .scaleAspectFit
        addSubview(imageView)
    }

    required init?(coder: NSCoder) { nil }

    func show(_ image: CGImage, photoID: String) {
        guard shown !== image || shownPhotoID != photoID else { return }
        let newPhoto = shown != nil && shownPhotoID != photoID
        shown = image
        shownPhotoID = photoID
        if newPhoto {
            // Another photo: start from the fitted size.
            laidOut = .zero
            zoomScale = ViewerZoom.fitScale
        }
        imageView.image = UIImage(cgImage: image)
        relayout(keepingZoom: laidOut != .zero)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        if bounds.size != laidOut {
            relayout(keepingZoom: false)
        }
        // Center with content insets. The image view's frame is in zoomed
        // coordinates, so moving the frame left it pinned to the top or side
        // once the scroll view filled the whole screen.
        let shownSize = CGSize(width: imageView.frame.width, height: imageView.frame.height)
        let dx = max(0, (bounds.width - shownSize.width) / 2)
        let dy = max(0, (bounds.height - shownSize.height) / 2)
        let inset = UIEdgeInsets(top: dy, left: dx, bottom: dy, right: dx)
        if contentInset != inset {
            contentInset = inset
        }
        // An inset alone does not move the content: the offset stays at zero,
        // so a photo smaller than the view sat against the top or leading edge.
        // Move the offset to the matching negative inset so it sits centered,
        // on first layout, after rotation, and after a zoom returns to fit.
        var offset = contentOffset
        if shownSize.width <= bounds.width + 0.5, !isDragging, !isDecelerating {
            offset.x = -dx
        }
        if shownSize.height <= bounds.height + 0.5, !isDragging, !isDecelerating {
            offset.y = -dy
        }
        if offset != contentOffset {
            contentOffset = offset
        }
    }

    private func relayout(keepingZoom: Bool) {
        guard let shown, bounds.width > 0, bounds.height > 0 else { return }
        let pixels = CGSize(width: shown.width, height: shown.height)
        let keep = keepingZoom ? zoomScale : ViewerZoom.fitScale
        zoomScale = ViewerZoom.fitScale
        fitSize = ViewerZoom.fitSize(image: pixels, in: bounds.size)
        imageView.frame = CGRect(origin: .zero, size: fitSize)
        contentSize = fitSize
        maximumZoomScale = ViewerZoom.maxScale(
            imagePixels: pixels,
            fitSize: fitSize,
            screenScale: window?.screen.scale ?? UIScreen.main.scale
        )
        laidOut = bounds.size
        zoomScale = min(max(keep, ViewerZoom.fitScale), maximumZoomScale)
    }
}

/// Routes taps for the whole iPhone viewer, whatever item is showing: a photo,
/// a movie, a 3D item, an unplayable video, or an item still loading.
///
/// The tap recognizers sit on the window, so they see every tap in the viewer
/// without taking touches away from the photo, the movie player, or the
/// controls. A tap that lands on a control (a button, the scrubber, the play
/// glyph, the backup chevron) is left to that control. The outer side zones
/// move to the previous or next item at once. A single tap in the middle waits
/// until a double tap has failed, then hides or shows the controls, so a
/// double tap in the middle only zooms. While a photo is zoomed in, taps do
/// not change item.
/// Every interactive viewer control puts one of these noninteractive views
/// behind itself. The router reads the control's current frame at touch time,
/// including after rotation, and leaves touches inside it to the control.
final class ViewerControlMarker: UIView {
    private static let markers = NSHashTable<ViewerControlMarker>.weakObjects()
    static let slop: CGFloat = 4

    init() {
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        backgroundColor = .clear
        isAccessibilityElement = false
        accessibilityElementsHidden = true
    }

    required init?(coder: NSCoder) { nil }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil {
            Self.markers.add(self)
        } else {
            Self.markers.remove(self)
        }
    }

    static func contains(_ point: CGPoint, in window: UIWindow) -> Bool {
        for marker in markers.allObjects {
            guard marker.window === window, !marker.bounds.isEmpty else { continue }
            let frame = marker.convert(marker.bounds, to: window)
            if frame.insetBy(dx: -slop, dy: -slop).contains(point) { return true }
        }
        return false
    }
}

private struct ViewerControlFrame: UIViewRepresentable {
    func makeUIView(context: Context) -> ViewerControlMarker { ViewerControlMarker() }
    func updateUIView(_ uiView: ViewerControlMarker, context: Context) {}
    func sizeThatFits(_ proposal: ProposedViewSize, uiView: ViewerControlMarker, context: Context) -> CGSize? {
        proposal.replacingUnspecifiedDimensions()
    }
}

/// Reports every quick, still touch as its own tap, including each tap of a
/// quick double tap. A single-tap recognizer can drop the first tap of a quick
/// pair while it waits to see whether a second tap follows, which made a quick
/// double tap on a side move only one photo.
final class EachTap: UIGestureRecognizer {
    var onTap: ((CGPoint) -> Void)?
    private struct Start {
        var point: CGPoint
        var time: TimeInterval
        var moved: Bool
    }
    private var starts: [ObjectIdentifier: Start] = [:]

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        super.touchesBegan(touches, with: event)
        let multiple = (event.allTouches?.filter { $0.phase != .ended && $0.phase != .cancelled }.count ?? 1) > 1
        for touch in touches {
            let key = ObjectIdentifier(touch)
            // A quick double tap can deliver the next began before the
            // previous tap ends. The previous tap was a real tap, so count it.
            for (_, previous) in starts {
                if !previous.moved, !multiple {
                    onTap?(previous.point)
                }
            }
            starts.removeAll()
            starts[key] = Start(point: touch.location(in: view), time: touch.timestamp, moved: multiple)
        }
        if multiple {
            for key in starts.keys { starts[key]?.moved = true }
        }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent) {
        super.touchesMoved(touches, with: event)
        for touch in touches {
            let key = ObjectIdentifier(touch)
            guard let start = starts[key] else { continue }
            let now = touch.location(in: view)
            if hypot(now.x - start.point.x, now.y - start.point.y) > 10 { starts[key]?.moved = true }
        }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent) {
        super.touchesEnded(touches, with: event)
        for touch in touches {
            guard let start = starts.removeValue(forKey: ObjectIdentifier(touch)) else { continue }
            // Judge movement from touchesMoved only. On a quick double tap the
            // end location can already belong to the other tap.
            guard !start.moved, touch.timestamp - start.time < 0.5 else { continue }
            onTap?(start.point)
        }
        if starts.isEmpty { state = .failed }
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent) {
        super.touchesCancelled(touches, with: event)
        for touch in touches { starts.removeValue(forKey: ObjectIdentifier(touch)) }
        if starts.isEmpty { state = .failed }
    }

    override func reset() {
        super.reset()
        // Keep touches that are still down; a quick second tap can begin
        // before the first tap has lifted.
    }
}

    struct ViewerTapRouter: UIViewRepresentable {
    var zoomed: Bool
    /// Movies keep their bottom play bar; taps there belong to the player.
    var reservesPlayerBar: Bool
    var onNavigate: (Int) -> Void
    var onCenterTap: () -> Void

    /// Height of the bottom band left to the movie player bar.
    static let playerBarBand: CGFloat = 96

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> RouterView {
        let view = RouterView()
        view.isUserInteractionEnabled = false
        view.backgroundColor = .clear
        context.coordinator.router = view
        context.coordinator.parent = self
        view.coordinator = context.coordinator
        return view
    }

    func updateUIView(_ view: RouterView, context: Context) {
        context.coordinator.parent = self
        context.coordinator.router = view
        view.coordinator = context.coordinator
        view.install()
    }

    static func dismantleUIView(_ view: RouterView, coordinator: Coordinator) {
        view.uninstall()
    }

    final class RouterView: UIView {
        weak var coordinator: Coordinator?
        private weak var host: UIWindow?
        private var recognizers: [UIGestureRecognizer] = []

        override func didMoveToWindow() {
            super.didMoveToWindow()
            if window == nil { uninstall() } else { install() }
        }

        func install() {
            guard let window, let coordinator else { return }
            if host === window, !recognizers.isEmpty { return }
            uninstall()
            let double = UITapGestureRecognizer(target: coordinator, action: #selector(Coordinator.doubleTap(_:)))
            double.numberOfTapsRequired = 2
            let side = EachTap(target: nil, action: nil)
            side.onTap = { [weak coordinator] point in coordinator?.sideTap(at: point) }
            let center = UITapGestureRecognizer(target: coordinator, action: #selector(Coordinator.centerTap(_:)))
            center.numberOfTapsRequired = 1
            center.require(toFail: double)
            for recognizer in [double, side, center] {
                recognizer.cancelsTouchesInView = false
                recognizer.delaysTouchesEnded = false
                recognizer.delegate = coordinator
                window.addGestureRecognizer(recognizer)
            }
            recognizers = [double, side, center]
            host = window
        }

        func uninstall() {
            for recognizer in recognizers {
                recognizer.view?.removeGestureRecognizer(recognizer)
            }
            recognizers = []
            host = nil
        }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        var parent: ViewerTapRouter?
        weak var router: RouterView?

        /// Only taps inside the viewer, and not on one of its controls.
        func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
            guard let parent, let router, let window = router.window else { return false }
            let point = touch.location(in: router)
            guard router.bounds.width > 0, router.bounds.contains(point) else { return false }
            // A sheet over the viewer (Info, the upload queue) handles its own taps.
            // The viewer itself is presented too, so only a sheet above it counts.
            if window.rootViewController?.presentedViewController?.presentedViewController != nil { return false }
            if parent.reservesPlayerBar,
               point.y > router.bounds.height - router.safeAreaInsets.bottom - ViewerTapRouter.playerBarBand {
                return false
            }
            return !ViewerControlMarker.contains(touch.location(in: window), in: window)
        }

        private func tappedX(_ recognizer: UITapGestureRecognizer) -> (CGFloat, CGFloat)? {
            guard let router, router.bounds.width > 0 else { return nil }
            return (recognizer.location(in: router).x, router.bounds.width)
        }

        func sideTap(at windowPoint: CGPoint) {
            guard let parent, let router, router.bounds.width > 0 else { return }
            let x = router.convert(windowPoint, from: router.window).x
            switch ViewerTapZones.action(x: x, width: router.bounds.width, tapCount: 1, zoomed: parent.zoomed) {
            case .previous: parent.onNavigate(-1)
            case .next: parent.onNavigate(1)
            case .zoom, .none: break
            }
        }

        @objc func centerTap(_ recognizer: UITapGestureRecognizer) {
            guard let parent, let (x, width) = tappedX(recognizer) else { return }
            guard !parent.zoomed else { return }
            if ViewerTapZones.zone(x: x, width: width) == .center {
                parent.onCenterTap()
            }
        }

        /// Double taps belong to the photo (zoom), and side double taps are
        /// already handled one by one. This recognizer only holds back the
        /// middle single tap until a double tap has failed.
        @objc func doubleTap(_ recognizer: UITapGestureRecognizer) {}
    }
}
#endif

struct LibraryPlayer: View {
    let source: MediaSource
    @State private var player: AVPlayer?

    var body: some View {
        Group {
            if let player {
                #if os(macOS)
                // SwiftUI's VideoPlayer crashes on the Mac when AVKit is not
                // linked into the app, so the Mac uses AVPlayerView directly.
                MacPlayerView(player: player)
                #else
                VideoPlayer(player: player)
                #endif
            } else {
                ProgressView()
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onAppear { prepare() }
        .onDisappear {
            player?.pause()
            player = nil
        }
    }

    private func prepare() {
        let item: AVPlayerItem
        switch source {
        case let .file(url):
            item = AVPlayerItem(url: url)
        case let .remote(url, token):
            let headers = MediaPlayback.assetHeaderFields(token: token)
            let options: [String: Any] = [MediaPlayback.httpHeaderFieldsKey: headers]
            let asset = AVURLAsset(url: url, options: options)
            item = AVPlayerItem(asset: asset)
        case .phoneAsset, .phoneLive:
            return
        }
        let player = AVPlayer(playerItem: item)
        self.player = player
        player.play()
    }
}

#if os(macOS)
/// The system player view with its inline controls.
struct MacPlayerView: NSViewRepresentable {
    let player: AVPlayer

    func makeNSView(context: Context) -> AVPlayerView {
        let view = AVPlayerView()
        view.controlsStyle = .inline
        view.player = player
        return view
    }

    func updateNSView(_ view: AVPlayerView, context: Context) {
        if view.player !== player {
            view.player = player
        }
    }

    static func dismantleNSView(_ view: AVPlayerView, coordinator: ()) {
        view.player?.pause()
        view.player = nil
    }
}
#endif

#if canImport(MapKit)
struct PlacesMap: View {
    @ObservedObject var pins: PlacePins
    var focus: GeoPoint?
    let open: (PlaceCluster) -> Void
    @State private var cameraPosition: MapCameraPosition = .automatic
    @State private var selectedClusterID: String?
    @State private var selectionGate = ClusterSelectionGate()
    @State private var fitted = false
    @State private var region = MKCoordinateRegion(
        center: CLLocationCoordinate2D(latitude: 20, longitude: 0),
        span: MKCoordinateSpan(latitudeDelta: 80, longitudeDelta: 80)
    )

    private var mapRegion: MapRegion {
        MapRegion(
            latitude: region.center.latitude,
            longitude: region.center.longitude,
            latitudeDelta: region.span.latitudeDelta,
            longitudeDelta: region.span.longitudeDelta
        )
    }

    var body: some View {
        let clusters = pins.clusters
        Map(position: $cameraPosition, selection: $selectedClusterID) {
            ForEach(clusters) { cluster in
                Annotation(
                    "",
                    coordinate: CLLocationCoordinate2D(latitude: cluster.latitude, longitude: cluster.longitude)
                ) {
                    Button {
                        handleClusterSelection(cluster)
                    } label: {
                        Text(cluster.count == 1 ? "1" : "\(cluster.count)")
                            .font(.caption.weight(.semibold))
                            .padding(10)
                            .background(.thinMaterial, in: Circle())
                            .contentShape(Capsule())
                    }
                    .buttonStyle(.plain)
                    .contentShape(Capsule())
                }
                .tag(cluster.id)
            }
        }
        .overlay(alignment: .top) {
            if !pins.message.isEmpty {
                Text(pins.message)
                    .font(.callout)
                    .foregroundStyle(AlbumenTheme.ink)
                    .multilineTextAlignment(.center)
                    .padding(12)
                    .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 10))
                    .padding()
            }
        }
        .onChange(of: selectedClusterID) { _, id in
            guard let id, let cluster = clusters.first(where: { $0.id == id }) else { return }
            handleClusterSelection(cluster)
        }
        .onMapCameraChange(frequency: .onEnd) { context in
            region = context.region
            pins.update(mapRegion)
        }
        .onAppear {
            fit()
            pins.update(mapRegion)
        }
        .onChange(of: focus?.id) { _, _ in fit() }
        .onChange(of: pins.loaded) { _, loaded in
            guard loaded, !fitted, focus == nil else { return }
            fitToPins()
        }
    }

    private func fit() {
        if let focus {
            region.center = CLLocationCoordinate2D(latitude: focus.latitude, longitude: focus.longitude)
            region.span = MKCoordinateSpan(latitudeDelta: 0.2, longitudeDelta: 0.2)
            cameraPosition = .region(region)
            fitted = true
            return
        }
        cameraPosition = .region(region)
        if pins.loaded {
            fitToPins()
        }
    }

    /// Frame the whole world of pins once, the first time they arrive.
    private func fitToPins() {
        let rows = pins.clusters
        guard !rows.isEmpty else { return }
        fitted = true
        let lats = rows.map(\.latitude)
        let lons = rows.map(\.longitude)
        guard let minLat = lats.min(), let maxLat = lats.max(),
              let minLon = lons.min(), let maxLon = lons.max()
        else { return }
        let next = MKCoordinateRegion(
            center: CLLocationCoordinate2D(latitude: (minLat + maxLat) / 2, longitude: (minLon + maxLon) / 2),
            span: MKCoordinateSpan(
                latitudeDelta: min(max((maxLat - minLat) * 1.4, 0.05), 160),
                longitudeDelta: min(max((maxLon - minLon) * 1.4, 0.05), 340)
            )
        )
        region = next
        cameraPosition = .region(next)
    }

    private func handleClusterSelection(_ cluster: PlaceCluster) {
        if selectionGate.open {
            selectedClusterID = nil
            return
        }
        selectionGate.open = true
        defer {
            selectionGate.open = false
            selectedClusterID = nil
        }
        switch PlaceSelection.handleClusterSelection(cluster: cluster, region: mapRegion) {
        case let .zoom(next):
            let nextRegion = MKCoordinateRegion(
                center: CLLocationCoordinate2D(latitude: next.latitude, longitude: next.longitude),
                span: MKCoordinateSpan(latitudeDelta: next.latitudeDelta, longitudeDelta: next.longitudeDelta)
            )
            region = nextRegion
            withAnimation(.easeInOut(duration: 0.45)) {
                cameraPosition = .region(nextRegion)
            }
        case .openGrid:
            open(cluster)
        }
    }
}


/// Keeps a map selection and a badge tap from handling the same click twice.
private final class ClusterSelectionGate {
    var open = false
}

struct PlacePreview: View {
    let name: String
    let latitude: Double
    let longitude: Double
    let showPlaces: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Map(position: .constant(.region(MKCoordinateRegion(
                center: CLLocationCoordinate2D(latitude: latitude, longitude: longitude),
                span: MKCoordinateSpan(latitudeDelta: 0.05, longitudeDelta: 0.05)
            )))) {
                Marker(name, coordinate: CLLocationCoordinate2D(latitude: latitude, longitude: longitude))
            }
            .frame(height: 160)
            .clipShape(RoundedRectangle(cornerRadius: 8))
            Text(String(format: "%.5f, %.5f", latitude, longitude))
                .font(.caption.monospaced())
                .foregroundStyle(AlbumenTheme.ink)
                .textSelection(.enabled)
            Button("Show in Places", action: showPlaces)
                .buttonStyle(.bordered)
        }
    }
}
#endif

struct PersonAvatar: View {
    let focus: PeopleFocus
    @ObservedObject var model: LibraryModel
    var side: CGFloat = 72
    @State private var image: CGImage?

    var body: some View {
        Group {
            if let image {
                PlatformImage.view(image)
                    .resizable()
                    .scaledToFill()
                    .allowsHitTesting(false)
            } else {
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(AlbumenTheme.line)
                    .overlay(
                        Image(systemName: focus.kind == "pet" ? "pawprint.fill" : "person.fill")
                            .font(.system(size: max(side * 0.34, 12)))
                            .foregroundStyle(AlbumenTheme.mute)
                    )
            }
        }
        .frame(width: side, height: side)
        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        .contentShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        .task(id: "\(focus.id)|\(focus.coverPath)|\(focus.cropX)|\(focus.cropY)") {
            if let prepared = model.snapshotFaces[focus.id] {
                image = prepared
            } else {
                image = await model.faceThumb(for: focus)
            }
        }
    }
}

struct PersonHeader: View {
    let focus: PeopleFocus
    @ObservedObject var model: LibraryModel
    var onBack: () -> Void
    /// The phone has a back button in the navigation bar, so it hides this one.
    var showsBack = true
    @State private var editing = false
    @State private var draft = ""
    @FocusState private var nameField: Bool
    @State private var merging = false
    @State private var reviewing = false

    private var suggestions: [MergeSuggestion] {
        VisionClusterer.suggestions(for: focus.id, in: model.peopleClusters, rejected: model.rejectedMergePairs)
    }

    var body: some View {
        HStack(spacing: 10) {
            if showsBack {
                Button("People", action: onBack)
                    .buttonStyle(.bordered)
            }
            PersonAvatar(focus: focus, model: model, side: 36)
            if editing {
                TextField("Name", text: $draft)
                    .textFieldStyle(.roundedBorder)
                    .frame(maxWidth: 220)
                    .focused($nameField)
                    .onSubmit(saveName)
                Button(action: saveName) {
                    Image(systemName: "checkmark")
                }
                .buttonStyle(.bordered)
            } else {
                Button(focus.name.isEmpty ? "Unnamed" : focus.name, action: beginRename)
                    .buttonStyle(.plain)
                    .font(.headline)
                    .foregroundStyle(AlbumenTheme.ink)
                    .lineLimit(1)
            }
            Menu {
                Button("Rename…", action: beginRename)
                if !suggestions.isEmpty {
                    Button("Review Merge Suggestions… (\(suggestions.count))") { reviewing = true }
                }
                Button("Merge with…") { merging = true }
                Button(focus.favorite ? "Unfavorite" : "Favorite") {
                    model.favoritePerson(focus.id, favorite: !focus.favorite)
                }
                Button(focus.kind == "pet" ? "Hide Pet" : "Hide Person") {
                    model.hidePerson(focus.id, hidden: true)
                    onBack()
                }
            } label: {
                Image(systemName: "ellipsis.circle")
            }
            .buttonStyle(.bordered)
            .fixedSize()
        }
        .sheet(isPresented: $merging) {
            MergePickerSheet(model: model, focus: focus)
        }
        .sheet(isPresented: $reviewing) {
            MergeReviewSheet(model: model, focus: focus)
        }
        .onChange(of: editing) { _, isEditing in
            if isEditing { nameField = true }
        }
    }

    private func beginRename() {
        draft = focus.name
        editing = true
    }

    private func saveName() {
        model.renamePerson(focus.id, name: draft)
        editing = false
    }
}

struct MergeSuggestionBanner: View {
    @ObservedObject var model: LibraryModel
    let focus: PeopleFocus

    var body: some View {
        let suggestions = VisionClusterer.suggestions(
            for: focus.id,
            in: model.peopleClusters,
            rejected: model.rejectedMergePairs
        )
        if !suggestions.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                Text("Possible matches (\(suggestions.count))")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(AlbumenTheme.mute)
                ForEach(suggestions.prefix(3)) { suggestion in
                    if let other = model.peopleClusters.first(where: { $0.id == suggestion.other(than: focus.id) }) {
                        HStack(spacing: 8) {
                            PersonAvatar(focus: PeopleFocus(other), model: model, side: 28)
                            Text(other.name.isEmpty ? "Unnamed" : other.name)
                                .foregroundStyle(AlbumenTheme.ink)
                                .lineLimit(1)
                            Text("\(other.photoCount)")
                                .font(.caption)
                                .foregroundStyle(AlbumenTheme.mute)
                            Spacer(minLength: 8)
                            Button("Merge") { model.mergePerson(other.id, into: focus.id) }
                                .buttonStyle(.bordered)
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                            Button("Not the same") { model.dismissMerge(focus.id, other.id) }
                                .buttonStyle(.bordered)
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                        }
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 8)
        }
    }
}

struct MergeSuggestionList: View {
    @ObservedObject var model: LibraryModel
    let suggestions: [MergeSuggestion]
    #if os(iOS)
    @State private var expanded = false
    #else
    @State private var expanded = true
    #endif

    var body: some View {
        DisclosureGroup(isExpanded: $expanded) {
            VStack(alignment: .leading, spacing: 10) {
                ForEach(suggestions) { suggestion in
                    if let left = model.peopleClusters.first(where: { $0.id == suggestion.leftID }),
                       let right = model.peopleClusters.first(where: { $0.id == suggestion.rightID }) {
                        HStack(spacing: 8) {
                            PersonAvatar(focus: PeopleFocus(left), model: model, side: 30)
                            PersonAvatar(focus: PeopleFocus(right), model: model, side: 30)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(label(left))
                                    .foregroundStyle(AlbumenTheme.ink)
                                    .lineLimit(1)
                                Text("\(left.photoCount) and \(right.photoCount) photos")
                                    .font(.caption)
                                    .foregroundStyle(AlbumenTheme.mute)
                            }
                            Spacer(minLength: 8)
                            Button("Merge") { model.mergePerson(right.id, into: left.id) }
                                .buttonStyle(.bordered)
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                            Button("Not the same") { model.dismissMerge(left.id, right.id) }
                                .buttonStyle(.bordered)
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                        }
                        .font(.subheadline)
                    }
                }
            }
            .padding(.top, 8)
        } label: {
            Text("Merge Suggestions (\(suggestions.count))")
                .font(.headline)
                .foregroundStyle(AlbumenTheme.ink)
        }
    }

    private func label(_ cluster: PeopleCluster) -> String {
        let left = cluster.name.isEmpty ? "Unnamed" : cluster.name
        return left
    }
}

struct MergePickerSheet: View {
    @ObservedObject var model: LibraryModel
    let focus: PeopleFocus
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let suggestions = VisionClusterer.suggestions(
            for: focus.id,
            in: model.peopleClusters,
            rejected: model.rejectedMergePairs
        )
        let suggested = Set(suggestions.map { $0.other(than: focus.id) })
        let others = model.peopleClusters.filter { $0.id != focus.id && $0.kind == focus.kind && !$0.hidden }
        let ordered = others.sorted { left, right in
            let leftSuggested = suggested.contains(left.id)
            let rightSuggested = suggested.contains(right.id)
            if leftSuggested != rightSuggested { return leftSuggested }
            return left.photoCount > right.photoCount
        }
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(ordered) { cluster in
                        Button {
                            model.mergePerson(cluster.id, into: focus.id)
                            dismiss()
                        } label: {
                            HStack(spacing: 10) {
                                PersonAvatar(focus: PeopleFocus(cluster), model: model, side: 44)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(cluster.name.isEmpty ? "Unnamed" : cluster.name)
                                        .foregroundStyle(AlbumenTheme.ink)
                                    Text("\(PhotoCountText.grouped(cluster.photoCount)) photos")
                                        .font(.caption)
                                        .foregroundStyle(AlbumenTheme.mute)
                                }
                                Spacer()
                                if suggested.contains(cluster.id) {
                                    Text("Suggested")
                                        .font(.caption.weight(.semibold))
                                        .foregroundStyle(AlbumenTheme.ink)
                                }
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .padding(8)
                    }
                }
                .padding(16)
            }
            .background(AlbumenTheme.canvas)
            .navigationTitle("Merge with…")
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar { Button("Done") { dismiss() } }
        }
        .desktopMinSize(width: 420, height: 480)
    }
}

struct MergeReviewSheet: View {
    @ObservedObject var model: LibraryModel
    let focus: PeopleFocus
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let suggestions = VisionClusterer.suggestions(
            for: focus.id,
            in: model.peopleClusters,
            rejected: model.rejectedMergePairs
        )
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    ForEach(suggestions) { suggestion in
                        if let other = model.peopleClusters.first(where: { $0.id == suggestion.other(than: focus.id) }) {
                            HStack(spacing: 10) {
                                PersonAvatar(focus: PeopleFocus(other), model: model, side: 48)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(other.name.isEmpty ? "Unnamed" : other.name)
                                        .foregroundStyle(AlbumenTheme.ink)
                                    Text("\(other.photoCount) photos")
                                        .font(.caption)
                                        .foregroundStyle(AlbumenTheme.mute)
                                }
                                Spacer()
                                Button("Merge") {
                                    model.mergePerson(other.id, into: focus.id)
                                }
                                .buttonStyle(.bordered)
                                Button("Not the same") {
                                    model.dismissMerge(focus.id, other.id)
                                }
                                .buttonStyle(.bordered)
                            }
                        }
                    }
                }
                .padding(16)
            }
            .background(AlbumenTheme.canvas)
            .navigationTitle("Possible matches")
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar { Button("Done") { dismiss() } }
        }
        .desktopMinSize(width: 480, height: 420)
    }
}

struct PeopleScreen: View {
    @ObservedObject var model: LibraryModel
    @State private var showHidden = false
    @State private var naming: PeopleCluster?
    @State private var draft = ""

    var body: some View {
        let people = ordered(model.peopleClusters.filter { $0.kind == "person" && (showHidden || !$0.hidden) })
        let pets = ordered(model.peopleClusters.filter { $0.kind == "pet" && (showHidden || !$0.hidden) })
        let suggestions = VisionClusterer.mergeSuggestions(in: model.peopleClusters, rejected: model.rejectedMergePairs)
        ScrollView {
            VStack(alignment: .leading, spacing: 28) {
                HStack(alignment: .firstTextBaseline) {
                    Text("People")
                        .font(.largeTitle.weight(.semibold))
                        .foregroundStyle(AlbumenTheme.ink)
                    Spacer()
                    if !model.peopleStatus.isEmpty {
                        Text(model.peopleStatus)
                            .font(.caption)
                            .foregroundStyle(AlbumenTheme.mute)
                    }
                    Menu {
                        Button(model.peoplePaused ? "Resume Finding People" : "Pause Finding People") {
                            model.peoplePaused.toggle()
                        }
                        Toggle("Show Hidden", isOn: $showHidden)
                    } label: {
                        Image(systemName: "ellipsis.circle")
                    }
                    .menuStyle(.borderlessButton)
                    .fixedSize()
                    .accessibilityLabel("People options")
                }
                if !suggestions.isEmpty {
                    MergeSuggestionList(model: model, suggestions: suggestions)
                }
                group("People", people, empty: "No people yet.")
                if !pets.isEmpty {
                    group("Pets", pets, empty: "")
                }
            }
            .padding(28)
        }
        .background(AlbumenTheme.canvas)
        .task { await model.refreshPeople() }
        .alert("Name", isPresented: Binding(get: { naming != nil }, set: { if !$0 { naming = nil } })) {
            TextField("Name", text: $draft)
            Button("Save") {
                if let naming {
                    model.renamePerson(naming.id, name: draft)
                }
                naming = nil
            }
            Button("Cancel", role: .cancel) { naming = nil }
        }
    }

    private func ordered(_ clusters: [PeopleCluster]) -> [PeopleCluster] {
        clusters.sorted { left, right in
            if left.favorite != right.favorite { return left.favorite }
            return left.photoCount > right.photoCount
        }
    }

    private func group(_ title: String, _ clusters: [PeopleCluster], empty: String) -> some View {
        VStack(alignment: .leading, spacing: 16) {
            if title != "People" {
                Text(title)
                    .font(.title2.weight(.semibold))
                    .foregroundStyle(AlbumenTheme.ink)
            }
            if clusters.isEmpty {
                Text(empty)
                    .foregroundStyle(AlbumenTheme.mute)
            }
            LazyVGrid(
                columns: [GridItem(.adaptive(minimum: 148, maximum: 188), spacing: 28, alignment: .top)],
                alignment: .leading,
                spacing: 28
            ) {
                ForEach(clusters) { cluster in
                    faceTile(cluster, peers: clusters)
                }
            }
        }
    }

    private func faceTile(_ cluster: PeopleCluster, peers: [PeopleCluster]) -> some View {
        let unnamed = cluster.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        return Button {
            model.showPerson(cluster)
        } label: {
            VStack(spacing: 10) {
                PersonAvatar(focus: PeopleFocus(cluster), model: model, side: 156)
                    .overlay(
                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                            .stroke(
                                unnamed ? AlbumenTheme.mute.opacity(0.75) : Color.clear,
                                style: StrokeStyle(lineWidth: 1, dash: unnamed ? [5, 4] : [])
                            )
                    )
                HStack(spacing: 4) {
                    Text(unnamed ? "Unnamed" : cluster.name)
                        .font(.headline)
                        .foregroundStyle(unnamed ? AlbumenTheme.mute : AlbumenTheme.ink)
                        .italic(unnamed)
                        .lineLimit(1)
                    if cluster.favorite {
                        Image(systemName: "heart.fill")
                            .font(.caption)
                            .foregroundStyle(Color(red: 0.86, green: 0.35, blue: 0.38))
                    }
                }
                Text("\(PhotoCountText.grouped(cluster.photoCount)) photos")
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                if cluster.hidden {
                    Text("Hidden")
                        .font(.caption2)
                        .foregroundStyle(AlbumenTheme.mute)
                }
            }
            .frame(maxWidth: .infinity)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(unnamed ? "Unnamed" : cluster.name), \(PhotoCountText.grouped(cluster.photoCount)) photos")
        .contextMenu {
            Button(unnamed ? "Add Name…" : "Rename…") {
                draft = cluster.name
                naming = cluster
            }
            Button(cluster.favorite ? "Unfavorite" : "Favorite") {
                model.favoritePerson(cluster.id, favorite: !cluster.favorite)
            }
            Button(cluster.hidden ? "Unhide" : "Hide") {
                model.hidePerson(cluster.id, hidden: !cluster.hidden)
            }
            Menu("Merge with") {
                ForEach(peers.filter { $0.id != cluster.id }) { other in
                    Button(other.name.isEmpty ? "Unnamed" : other.name) {
                        model.mergePerson(cluster.id, into: other.id)
                    }
                }
            }
        }
    }
}

struct PhotoInspector: View {
    let photo: LibraryPhoto
    let report: SidecarReport?
    @ObservedObject var model: LibraryModel
    @Environment(\.dismiss) private var dismiss
    @State private var copied = ""

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    Text("Merged metadata")
                        .font(.headline)
                        .foregroundStyle(AlbumenTheme.ink)
                    metaLine("File", photo.name)
                    metaLine("Capture date", photo.stamp)
                    metaLine("Caption", report?.caption ?? "—")
                    metaLine("Keywords", keywords)
                    metaLine("Sidecar rating", report?.rating.map(String.init) ?? "—")
                    metaLine("GPS", gps)
                    #if canImport(MapKit)
                    if let latitude = photo.latitude ?? report?.latitude,
                       let longitude = photo.longitude ?? report?.longitude,
                       latitude != 0 || longitude != 0 {
                        PlacePreview(name: photo.name, latitude: latitude, longitude: longitude) {
                            model.placeFocus = GeoPoint(id: photo.id, latitude: latitude, longitude: longitude)
                            model.placeIDs = nil
                            model.showingPlaces = true
                        }
                    }
                    #endif
                    HStack {
                        Button {
                            Task { await model.toggleFavorite(photo) }
                        } label: {
                            Label(
                                model.isFavorite(photo) ? "Favorite" : "Not a favorite",
                                systemImage: model.isFavorite(photo) ? "heart.fill" : "heart"
                            )
                        }
                        .buttonStyle(.bordered)
                        ForEach(1...5, id: \.self) { star in
                            Button {
                                Task { await model.setRating(photo, star) }
                            } label: {
                                Image(systemName: star <= model.rating(of: photo) ? "star.fill" : "star")
                            }
                            .buttonStyle(.plain)
                            .foregroundStyle(Color(red: 0.86, green: 0.74, blue: 0.42))
                        }
                    }
                    Text("Sidecars")
                        .font(.headline)
                        .foregroundStyle(AlbumenTheme.ink)
                    if let report, DevelopAdjustments.combining(report.sidecars).reproducible {
                        Text("A sidecar describes a crop or rotation. The viewer shows that edit and leaves the original unchanged.")
                            .foregroundStyle(AlbumenTheme.mute)
                    }
                    if let report, report.sidecars.isEmpty {
                        Text("No sidecar is beside this photo.")
                            .foregroundStyle(AlbumenTheme.mute)
                    } else if report == nil {
                        Text("Reading sidecars…")
                            .foregroundStyle(AlbumenTheme.mute)
                    } else if let report {
                        ForEach(report.sidecars, id: \.filename) { sidecar in
                            sidecarBlock(sidecar)
                        }
                    }
                }
                .padding(20)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .background(AlbumenTheme.canvas)
            .navigationTitle("Info")
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                Button("Done") { dismiss() }
            }
        }
        .desktopMinSize(width: 420, height: 480)
    }

    private var keywords: String {
        let words = report?.keywords ?? []
        return words.isEmpty ? "—" : words.joined(separator: ", ")
    }

    private var gps: String {
        guard let lat = report?.latitude, let lon = report?.longitude else { return "—" }
        return String(format: "%.5f, %.5f", lat, lon)
    }

    private func metaLine(_ label: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label)
                .font(.caption)
                .foregroundStyle(AlbumenTheme.mute)
            Text(value)
                .foregroundStyle(AlbumenTheme.ink)
                .textSelection(.enabled)
        }
    }

    private func sidecarBlock(_ sidecar: SidecarFile) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(sidecar.filename)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(AlbumenTheme.ink)
                .textSelection(.enabled)
            Text("\(sidecar.kind) · \(sidecar.sizeBytes) bytes")
                .font(.caption)
                .foregroundStyle(AlbumenTheme.mute)
            Text("SHA-256")
                .font(.caption)
                .foregroundStyle(AlbumenTheme.mute)
            Text(sidecar.sha256.isEmpty ? "—" : sidecar.sha256)
                .font(.system(.caption2, design: .monospaced))
                .foregroundStyle(AlbumenTheme.ink)
                .textSelection(.enabled)
            Button(copied == sidecar.sha256 ? "Copied" : "Copy SHA-256") {
                copy(sidecar.sha256)
            }
            .buttonStyle(.bordered)
            DisclosureGroup("Text preview") {
                Text(sidecar.preview.isEmpty ? "This sidecar has no text preview." : sidecar.preview)
                    .font(.system(.caption, design: .monospaced))
                    .foregroundStyle(AlbumenTheme.ink)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .foregroundStyle(AlbumenTheme.ink)
        }
        .padding(12)
        .background(AlbumenTheme.sidebar)
        .clipShape(RoundedRectangle(cornerRadius: 8))
    }

    private func copy(_ text: String) {
        #if os(macOS)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        #else
        UIPasteboard.general.string = text
        #endif
        copied = text
    }
}

#if os(macOS)
struct AgentsPanel: View {
    @ObservedObject private var config = AgentConfig.shared

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text("Agents")
                    .font(.headline)
                    .foregroundStyle(AlbumenTheme.ink)
                Text(config.status)
                    .foregroundStyle(AlbumenTheme.mute)
                Text("This app does not call person_confirm, person_set_birthdate, or person_propagate.")
                    .foregroundStyle(AlbumenTheme.mute)
                if !config.snippet.isEmpty {
                    Text(config.snippet)
                        .font(.system(.body, design: .monospaced))
                        .textSelection(.enabled)
                        .foregroundStyle(AlbumenTheme.ink)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(12)
                        .background(AlbumenTheme.sidebar)
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                }
            }
            .padding(20)
        }
    }
}

struct DiagnosticsPanel: View {
    @ObservedObject private var config = AgentConfig.shared
    @State private var summary = "Open this page to read the local log."
    @State private var entries: [DiagnosticEntry] = []

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text("Diagnostics")
                    .font(.headline)
                    .foregroundStyle(AlbumenTheme.ink)
                Text(config.status)
                    .foregroundStyle(AlbumenTheme.mute)
                Text("Activity stays in the data folder. Nothing is sent off this Mac.")
                    .foregroundStyle(AlbumenTheme.mute)
                Text(summary)
                    .font(.body)
                    .foregroundStyle(AlbumenTheme.ink)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Text("Recent activity, newest first")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(AlbumenTheme.ink)
                if entries.isEmpty {
                    Text("No activity yet.")
                        .foregroundStyle(AlbumenTheme.mute)
                } else {
                    ForEach(entries) { entry in
                        HStack(alignment: .firstTextBaseline, spacing: 12) {
                            Text(entry.at)
                                .frame(width: 168, alignment: .leading)
                            Text(entry.level)
                                .frame(width: 64, alignment: .leading)
                            Text(entry.job)
                                .frame(width: 72, alignment: .leading)
                            Text(entry.message)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(entry.level == "error" ? Color(red: 0.93, green: 0.55, blue: 0.52) : AlbumenTheme.ink)
                        .textSelection(.enabled)
                    }
                }
                Button("Save report…") { save(redact: false) }
                    .buttonStyle(.bordered)
                Button("Save report with paths redacted…") { save(redact: true) }
                    .buttonStyle(.bordered)
            }
            .padding(20)
        }
        .task { reload() }
    }

    private func reload() {
        guard let data = try? AlbumenDataFolder.root() else {
            summary = "The data folder is unavailable."
            entries = []
            return
        }
        let status = (try? String(contentsOf: data.appendingPathComponent("diagnostics/status.json"), encoding: .utf8)) ?? ""
        let log = (try? String(contentsOf: data.appendingPathComponent("diagnostics/activity.jsonl"), encoding: .utf8)) ?? ""
        summary = DiagnosticsText.summary(statusJSON: status)
        entries = DiagnosticsText.screenEntries(jsonl: log)
    }

    private func save(redact: Bool) {
        let panel = NSSavePanel()
        panel.canCreateDirectories = true
        panel.nameFieldStringValue = "albumen-diagnostics.json"
        panel.prompt = "Save"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        guard let data = try? AlbumenDataFolder.root() else { return }
        let status = (try? String(contentsOf: data.appendingPathComponent("diagnostics/status.json"), encoding: .utf8)) ?? ""
        let log = (try? String(contentsOf: data.appendingPathComponent("diagnostics/activity.jsonl"), encoding: .utf8)) ?? ""
        let report = DiagnosticsText.reportJSON(
            statusJSON: status,
            activityJSONL: log,
            dataPath: redact ? data.path : ""
        )
        try? report.data(using: .utf8)?.write(to: url)
    }
}

struct PairingPanel: View {
    @ObservedObject var model: LibraryModel
    var close: (() -> Void)? = nil
    @ObservedObject private var folderAccess = MacFolderAccess.shared
    @Environment(\.dismiss) private var dismiss
    @State private var code: PairingState.ReadyCode?
    @State private var codeIdentity = ""
    @State private var codeExpires = Date.distantPast
    @State private var devices: [KnownDevice] = []
    @State private var devicesIdentity = ""
    @State private var network: Bool? = PairingNetwork.current()
    @State private var networkSignature = ""
    @State private var mintFailure: String?
    @State private var mintAttempts = 0
    @State private var waitingSince = Date()
    @State private var waitingLibrary = ""
    @State private var showMore = false
    @State private var refreshing = false

    var previewState: PairingState? = nil

    var body: some View {
        PairingContent(
            state: previewState ?? state,
            deviceDetails: AnyView(moreDetails),
            hasDetails: previewState == nil && isReady,
            showMore: $showMore,
            perform: perform
        )
        .task {
            guard previewState == nil else { return }
            while !Task.isCancelled {
                await refresh()
                try? await Task.sleep(nanoseconds: 500_000_000)
            }
        }
    }

    private var library: URL? {
        LanHost.shared.library ?? model.selectedLibrary
    }

    private var state: PairingState {
        var input = PairingState.Input()
        input.hasLibrary = library != nil
        input.selectionFailure = folderAccess.selectionFailure
        input.serverFailure = LanHost.shared.failure ?? mintFailure
        input.localNetworkAvailable = network
        input.code = code
        return PairingState.map(input)
    }

    private var isReady: Bool {
        if case .ready = state { return true }
        return false
    }

    private var moreDetails: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let code {
                Text(code.link)
                    .font(.system(.caption, design: .monospaced))
                    .textSelection(.enabled)
                    .foregroundStyle(AlbumenTheme.ink)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Button("Copy pairing link") { copy() }
                    .buttonStyle(.bordered)
                Button("New code") {
                    Task {
                        code = nil
                        await refresh()
                    }
                }
                .buttonStyle(.bordered)
            }
            Text("Paired devices")
                .font(.subheadline.weight(.semibold))
            if devices.isEmpty {
                Text("No iPhone is paired yet.")
                    .foregroundStyle(AlbumenTheme.mute)
            } else {
                ForEach(devices, id: \.id) { device in
                    HStack {
                        VStack(alignment: .leading) {
                            Text(device.name)
                            Text(device.created).font(.caption).foregroundStyle(AlbumenTheme.mute)
                        }
                        Spacer()
                        Button("Remove") { Task { await revoke(device.id) } }
                            .buttonStyle(.bordered)
                    }
                }
            }
        }
    }

    private func perform() {
        if folderAccess.selectionFailure != nil {
            chooseFolder()
            return
        }
        switch state {
        case .noLibrary:
            chooseFolder()
        case .startingServer, .ready:
            if let close { close() } else { dismiss() }
        case .noNetwork:
            Task { await refresh() }
        case .serverFailed:
            mintFailure = nil
            mintAttempts = 0
            waitingSince = Date()
            code = nil
            if let url = library ?? restoredLibrary() {
                LanHost.shared.retry(library: url)
            }
            Task { await refresh() }
        }
    }

    private func restoredLibrary() -> URL? {
        LibraryBookmark.restore()
    }

    private func chooseFolder() {
        folderAccess.choose(model: model)
    }

    private func refresh() async {
        guard !refreshing else { return }
        refreshing = true
        defer { refreshing = false }

        let currentNetwork = PairingNetwork.current()
        network = currentNetwork
        let signature = (PairingNetwork.interfaces() ?? [])
            .filter { $0.up && PairingNetwork.usableAddress($0.address) }
            .map { $0.name + "=" + $0.address }
            .sorted()
            .joined(separator: ",")
        if signature != networkSignature {
            if !networkSignature.isEmpty || code != nil { code = nil }
            networkSignature = signature
        }

        let path = library?.path ?? ""
        if path != waitingLibrary {
            waitingLibrary = path
            waitingSince = Date()
            code = nil
            mintFailure = nil
            mintAttempts = 0
            devices = []
            devicesIdentity = ""
        }
        guard !path.isEmpty else {
            code = nil
            return
        }

        guard let status = loadStatus(),
              let pid = LanHost.shared.pid,
              status.pid == Int(pid)
        else {
            code = nil
            if LanHost.shared.failure == nil, LanHost.shared.pid == nil,
               Date().timeIntervalSince(waitingSince) > 30 {
                mintFailure = "The library server is not running."
            }
            return
        }
        LanHost.shared.confirmRunning()
        if mintFailure == "The library server is not running." {
            mintFailure = nil
        }

        let identity = "\(status.pid):\(status.port)"
        if identity != codeIdentity {
            code = nil
            codeIdentity = identity
        }
         if code != nil, Date() >= codeExpires {
            code = nil
        }

        if devicesIdentity != identity {
            devicesIdentity = identity
            await loadDevices(status)
        }

        guard code == nil, mintFailure == nil else { return }
        // A VPN can connect after the library server started. Ask the server
        // again when another interface now has a usable address.
        let override = ProcessInfo.processInfo.environment["ALBUMEN_LAN_ADVERTISE"] ?? ""
        let otherInterface = override.trimmingCharacters(in: .whitespaces).isEmpty
            && (PairingNetwork.interfaces() ?? []).contains {
                $0.up && !$0.name.hasPrefix("lo") && PairingNetwork.usableAddress($0.address)
            }
        if currentNetwork == false && PairingNetwork.reachable(status.urls).isEmpty && !otherInterface {
            return
        }
        await mint(status, identity: identity)
    }

    private func mint(_ status: LanServerStatus, identity: String) async {
        var reason = "The library server returned an invalid pairing code."
        do {
            guard let request = RemoteLibraryRequest.adminMint(base: status.loopbackBase, adminToken: status.adminToken) else {
                mintFailure = "Albumen could not connect to its library server."
                return
            }
            let (data, response) = try await URLSession.shared.data(for: request)
            guard !Task.isCancelled else { return }
            if let http = response as? HTTPURLResponse, http.statusCode == 200,
               let text = String(data: data, encoding: .utf8),
               let minted = LanAdminDecoder.minted(from: text) {
                guard LanHost.shared.pid.map({ Int($0) }) == status.pid, codeIdentity == identity else { return }
                let addresses = PairingNetwork.reachable(minted.payload.urls)
                if !addresses.isEmpty && QrCode.image(PairingScanLink.make(token: minted.payload.token, urls: minted.payload.urls)) == nil {
                    mintFailure = "Albumen could not draw the pairing QR code."
                    return
                }
                codeExpires = Date().addingTimeInterval(TimeInterval(max(minted.expiresIn, 1)))
                code = PairingState.ReadyCode(
                    link: minted.link,
                    addresses: addresses,
                    scanLink: PairingScanLink.make(token: minted.payload.token, urls: minted.payload.urls)
                )
                if addresses.isEmpty && network != false {
                    mintAttempts += 1
                    if mintAttempts >= 4 {
                        mintFailure = "The library server did not provide a network address for this Mac."
                    } else {
                        code = nil
                    }
                    return
                }
                mintAttempts = 0
                return
            }
            if let http = response as? HTTPURLResponse {
                let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
                reason = (object?["error"] as? String) ?? "The library server answered HTTP \(http.statusCode)."
            }
        } catch {
            if Task.isCancelled { return }
            reason = error.localizedDescription
        }
        mintAttempts += 1
        if mintAttempts >= 4 {
            mintFailure = reason
        }
    }

    private func loadDevices(_ status: LanServerStatus) async {
        guard let request = RemoteLibraryRequest.adminDevices(base: status.loopbackBase, adminToken: status.adminToken),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200,
              let text = String(data: data, encoding: .utf8)
        else { return }
        devices = LanAdminDecoder.devices(from: text)
    }

    private func revoke(_ id: String) async {
        guard let status = loadStatus(),
              let request = RemoteLibraryRequest.adminRevoke(
                base: status.loopbackBase,
                adminToken: status.adminToken,
                deviceID: id
              ),
              let (_, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200
        else { return }
        await loadDevices(status)
    }

    private func copy() {
        guard let link = code?.link, !link.isEmpty else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(link, forType: .string)
    }

    private func loadStatus() -> LanServerStatus? {
        guard let root = try? AlbumenDataFolder.root(),
              let text = try? String(contentsOf: root.appendingPathComponent("lan-server.json"), encoding: .utf8),
              let status = LanServerStatus.parse(text)
        else { return nil }
        if status.pid > 1 {
            if kill(pid_t(status.pid), 0) != 0 && errno != EPERM {
                return nil
            }
        }
        return status
    }
}

struct PairingContent: View {
    let state: PairingState
    var deviceDetails = AnyView(EmptyView())
    var hasDetails = false
    @Binding var showMore: Bool
    let perform: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            Text("Pair iPhone")
                .font(.title2.weight(.semibold))
                .foregroundStyle(AlbumenTheme.ink)
            Text(state.message)
                .foregroundStyle(AlbumenTheme.ink)
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
                .accessibilityIdentifier("pairing-message")
            switch state {
            case .ready(let link):
                if let image = QrCode.image(link) {
                    Image(nsImage: NSImage(cgImage: image, size: NSSize(width: image.width, height: image.height)))
                        .interpolation(.none)
                        .resizable()
                        .aspectRatio(contentMode: .fit)
                        .frame(maxWidth: 360, maxHeight: 360)
                        .padding(8)
                        .background(Color.white)
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                        .frame(maxWidth: .infinity)
                        .accessibilityIdentifier("pairing-qr")
                }
            case .startingServer:
                ProgressView()
                    .controlSize(.small)
                    .accessibilityHidden(true)
            case .noLibrary, .noNetwork, .serverFailed:
                EmptyView()
            }
            Button(state.actionTitle, action: perform)
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .keyboardShortcut(.defaultAction)
                .accessibilityIdentifier("pairing-primary-action")
            if hasDetails {
                DisclosureGroup("Pairing link and devices", isExpanded: $showMore) {
                    deviceDetails.padding(.top, 8)
                }
                .foregroundStyle(AlbumenTheme.mute)
            }
        }
        .padding(24)
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .background(AlbumenTheme.canvas)
    }
}
#endif

private struct ConnectionSheetHeightKey: PreferenceKey {
    static var defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) {
        value = max(value, nextValue())
    }
}

struct ConnectionDetailSheet: View {
    @ObservedObject var model: LibraryModel
    var connectMac: (() -> Void)?
    @Environment(\.dismiss) private var dismiss
    /// The height of everything in the sheet, so the sheet can end where its content ends.
    @State private var contentHeight: CGFloat = 0

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                let status = ConnectionSheetStatus.from(linkState: model.linkState, paired: model.pairedDevice != nil, lastRequest: model.lastConnectionRequest)
                Text(status.title(model.libraryHostName))
                    .font(.headline)
                    .foregroundStyle(AlbumenTheme.ink)
                    .accessibilityIdentifier("connection-sheet-status")
                Text(status == .connected ? ConnectionCopy.connectedDetail(model.libraryHostName) : ConnectionCopy.detail(model.libraryHostName))
                    .foregroundStyle(AlbumenTheme.mute)
                    .fixedSize(horizontal: false, vertical: true)
                PreviewSettingsSection(sync: model.previewSync)
                TranscriptionStatusLine(model: model)
                if status == .unreachable {
                    Button("Try again") { model.wakeReach() }
                        .buttonStyle(.bordered)
                        .accessibilityIdentifier("connection-sheet-retry")
                }
                if let connectMac, status.offersPairAgain {
                    Button(status == .notPaired ? ConnectionCopy.connectAffordance(model.libraryHostName) : "Pair again", action: connectMac)
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("connection-sheet-pair-again")
                }
                Button("Close") { dismiss() }
                    .buttonStyle(.bordered)
                AppVersionLabel()
            }
            .padding(24)
            .frame(maxWidth: .infinity, alignment: .topLeading)
            .background(
                GeometryReader { proxy in
                    Color.clear.preference(key: ConnectionSheetHeightKey.self, value: proxy.size.height)
                }
            )
        }
        .scrollBounceBehavior(.basedOnSize)
        .background(AlbumenTheme.canvas)
        .onPreferenceChange(ConnectionSheetHeightKey.self) { height in
            if height > 0 { contentHeight = height }
        }
        #if os(iOS)
        .presentationDetents(contentHeight > 0 ? [.height(contentHeight)] : [.medium])
        .presentationDragIndicator(.visible)
        #endif
        .onAppear {
            model.refreshPreviewCacheSize()
            // Ask again now, and let Bonjour find the computer if its port changed.
            if model.pairedDevice != nil { model.wakeReach() }
        }
    }
}

struct AppVersionLabel: View {
    var body: some View {
        let info = Bundle.main.infoDictionary
        Text(AppVersionText.line(info: info))
            .font(.caption)
            .foregroundStyle(AlbumenTheme.mute)
            .multilineTextAlignment(.center)
            .fixedSize(horizontal: false, vertical: true)
            .textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .center)
            .accessibilityLabel(AppVersionText.accessibilityLabel(info: info))
            .accessibilityIdentifier("app-version")
    }
}

/// One quiet line in Settings saying whether videos can be transcribed on the
/// library computer, for example "Transcription: needs a speech engine".
struct TranscriptionStatusLine: View {
    @ObservedObject var model: LibraryModel

    var body: some View {
        Group {
            if !model.transcriptionStatusLabel.isEmpty {
                Text(model.transcriptionStatusLabel)
                    .font(.callout)
                    .foregroundStyle(AlbumenTheme.mute)
                    .accessibilityIdentifier("transcription-status")
            }
        }
        .task { await model.reloadTranscripts() }
    }
}

/// How much room the saved previews take on this device, and a limit the person can change.
struct PreviewSettingsSection: View {
    @ObservedObject var sync: PreviewSync
    @Environment(\.scenePhase) private var scenePhase
    @State private var storage = PreviewStorage(available: nil, total: nil)
    @State private var loaded = false
    @State private var text = ""
    @State private var sliderDraft: Int64?
    @State private var dragging = false
    @FocusState private var editing: Bool

    private var maximum: Int64 {
        PreviewCap.maximum(storage, used: sync.savedBytes, current: sync.capBytes)
    }

    // A saved limit stays as chosen if free space later drops. The slider still shows it.
    private var sliderMaximum: Int64 {
        max(maximum, sync.capBytes)
    }

    private var shown: Int64 { sliderDraft ?? sync.capBytes }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Previews on this device")
                .font(.headline)
                .foregroundStyle(AlbumenTheme.ink)
            Text("\(PreviewNumbers.grouped(sync.savedPhotos)) previews · \(ByteCountText.line(Int(sync.savedBytes))) of \(PreviewCap.label(sync.capBytes))")
                .foregroundStyle(AlbumenTheme.ink)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("preview-usage")
            ProgressView(value: min(Double(sync.savedBytes), Double(sync.capBytes)), total: Double(max(sync.capBytes, 1)))
                .tint(AlbumenTheme.select)
            if let line = sync.phase.sentence(saved: sync.savedPhotos, target: sync.macTarget, skipped: sync.macSkipped) {
                Text(line)
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("preview-status")
            }
            HStack(spacing: 8) {
                Label("Size limit", systemImage: "internaldrive")
                    .foregroundStyle(AlbumenTheme.ink)
                    .accessibilityIdentifier("preview-cap")
                Spacer(minLength: 8)
                TextField("GB", text: $text)
                    .textFieldStyle(.roundedBorder)
                    .multilineTextAlignment(.trailing)
                    .frame(maxWidth: 130)
                    .focused($editing)
                    #if os(iOS)
                    .keyboardType(.decimalPad)
                    #endif
                    .onSubmit { finishEditing() }
                    .accessibilityLabel("Size limit in gigabytes")
                    .accessibilityIdentifier("preview-cap-input")
                Text("GB")
                    .foregroundStyle(AlbumenTheme.ink)
                if editing || hasPendingText {
                    Button("Done") { finishEditing() }
                        .buttonStyle(.borderless)
                        .accessibilityIdentifier("preview-cap-done")
                }
            }
            Slider(
                value: Binding(
                    get: { PreviewCap.sliderPosition(shown, maximum: sliderMaximum) },
                    set: { position in
                        let upper = sliderMaximum
                        // The slider ends at the device maximum or at a preserved saved limit.
                        // Moving within that range never raises the limit above either.
                        let value = PreviewCap.sliderValue(position, maximum: upper)
                        sliderDraft = value
                        text = PreviewCap.inputText(value)
                        if !dragging {
                            apply(value)
                            sliderDraft = nil
                        }
                    }
                ),
                in: 0...1,
                onEditingChanged: { started in
                    if started {
                        dragging = true
                        editing = false
                        refreshStorage()
                    } else {
                        if let draft = sliderDraft {
                            apply(draft)
                            sliderDraft = nil
                            dragging = false
                            text = PreviewCap.inputText(sync.capBytes)
                        } else {
                            // A slider touch that did not change its value keeps the typed number.
                            dragging = false
                            commitText()
                        }
                    }
                }
            )
            .tint(AlbumenTheme.select)
            .disabled(!loaded || sliderMaximum <= PreviewCap.minimum)
            .accessibilityLabel("Size limit")
            .accessibilityValue(PreviewCap.label(shown))
            .accessibilityIdentifier("preview-cap-slider")
            HStack {
                Text(PreviewCap.label(PreviewCap.minimum))
                Spacer()
                Text(PreviewCap.label(sliderMaximum))
                    .accessibilityIdentifier("preview-cap-maximum")
            }
            .font(.caption)
            .foregroundStyle(AlbumenTheme.mute)
            if loaded, let available = storage.available {
                Text(spaceLine(available))
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("preview-free-space")
            }
            Text("Lowering the limit removes the least recently viewed previews first. Your original photos stay where they are.")
                .font(.caption)
                .foregroundStyle(AlbumenTheme.mute)
                .fixedSize(horizontal: false, vertical: true)
            Text("Made again this launch: \(PreviewMetrics.rebuilds)")
                .font(.caption)
                .foregroundStyle(AlbumenTheme.mute)
                .accessibilityIdentifier("preview-rebuilds")
        }
        .onAppear {
            refreshStorage()
            text = PreviewCap.inputText(sync.capBytes)
            loaded = true
        }
        .onChange(of: editing) { wasEditing, isEditing in
            if wasEditing && !isEditing && !dragging { commitText() }
        }
        .onChange(of: sync.savedBytes) { _, _ in refreshStorage() }
        .onChange(of: sync.capBytes) { _, value in
            if !editing && sliderDraft == nil { text = PreviewCap.inputText(value) }
        }
        .onChange(of: scenePhase) { _, phase in
            // Brief interruptions keep an unfinished entry as it is.
            if phase == .active { refreshStorage() }
        }
        .onDisappear { finishEditing() }
    }

    private var hasPendingText: Bool {
        loaded && sliderDraft == nil && !dragging && text != PreviewCap.inputText(sync.capBytes)
    }

    private func spaceLine(_ available: Int64) -> String {
        if let total = storage.total, total > 0 {
            return "\(PreviewCap.spaceText(available)) free of \(PreviewCap.spaceText(total)) on this device"
        }
        return "\(PreviewCap.spaceText(available)) free on this device"
    }

    private func refreshStorage() {
        storage = sync.storage()
    }

    private func apply(_ value: Int64) {
        guard value != sync.capBytes else { return }
        sync.setCap(value)
    }

    private func commitText() {
        guard loaded else { return }
        if let draft = sliderDraft {
            apply(draft)
            sliderDraft = nil
            dragging = false
        } else if text != PreviewCap.inputText(sync.capBytes) {
            refreshStorage()
            apply(PreviewCap.resolve(text, current: sync.capBytes, maximum: maximum))
        }
        text = PreviewCap.inputText(sync.capBytes)
    }

    private func finishEditing() {
        commitText()
        editing = false
    }
}

struct DeviceRoleToggles: View {
    @Binding var roles: DeviceRoles
    var changed: (DeviceRoles) -> Void
    /// Shown under Source when this device sends to a named archive.
    var sourceDetail: String? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            row(DeviceRoles.archiveTitle, DeviceRoles.archiveDetail, \.archive)
            row(DeviceRoles.sourceTitle, sourceDetail ?? DeviceRoles.sourceDetail, \.source)
            row(DeviceRoles.viewerTitle, DeviceRoles.viewerDetail, \.viewer)
        }
    }

    private func row(
        _ title: String,
        _ detail: String,
        _ key: WritableKeyPath<DeviceRoles, Bool>
    ) -> some View {
        HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .foregroundStyle(AlbumenTheme.ink)
                Text(detail)
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 12)
            Toggle("", isOn: Binding(
                get: { roles[keyPath: key] },
                set: { value in
                    roles[keyPath: key] = value
                    changed(roles)
                }
            ))
            .labelsHidden()
            .toggleStyle(.switch)
        }
    }
}

#if os(macOS)
struct LanStayAvailableToggle: View {
    @State private var stayAvailable = true

    var body: some View {
        Toggle("Share library with my devices", isOn: $stayAvailable)
            .foregroundStyle(AlbumenTheme.ink)
            .onAppear { stayAvailable = current() }
            .onChange(of: stayAvailable) { _, value in
                guard let root = try? AlbumenDataFolder.root() else { return }
                try? LanAvailability.save(stayAvailable: value, directory: root)
            }
        Text(LanAvailability.menuLine(stayAvailable: stayAvailable))
            .font(.caption)
            .foregroundStyle(AlbumenTheme.mute)
    }

    private func current() -> Bool {
        guard let root = try? AlbumenDataFolder.root() else { return true }
        return LanAvailability.stayAvailable(in: root)
    }
}

struct LibrarySettingsSheet: View {
    @ObservedObject var model: LibraryModel
    var chooseFolder: () -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var tab = SettingsTab.devices
    @State private var showPairing = false

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                Text("Settings")
                    .font(.title2.weight(.semibold))
                    .foregroundStyle(AlbumenTheme.ink)
                Spacer()
                Button("Done") { dismiss() }
                    .buttonStyle(.bordered)
            }
            Picker("Settings", selection: $tab) {
                ForEach(SettingsTab.order, id: \.self) { item in
                    Text(item.title).tag(item)
                }
            }
            .pickerStyle(.segmented)
            settingsPage
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .padding(20)
        .desktopMinSize(width: 720, height: 640)
        .background(AlbumenTheme.canvas)
        .sheet(isPresented: $showPairing) {
            ScrollView {
                PairingPanel(model: model, close: { showPairing = false })
            }
            .desktopMinSize(width: 440, height: 320)
            .background(AlbumenTheme.canvas)
        }
    }

    @ViewBuilder
    private var settingsPage: some View {
        switch tab {
        case .devices:
            VStack(alignment: .leading, spacing: 12) {
                Button("Pair device…") { showPairing = true }
                    .buttonStyle(.borderedProminent)
                DevicesRolesSheet(model: model, showsChrome: false)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        case .library:
                VStack(alignment: .leading, spacing: 12) {
                    Text("Photo folder")
                        .font(.headline)
                        .foregroundStyle(AlbumenTheme.ink)
                    Text(model.sourceLabel.isEmpty ? "No folder chosen yet" : model.sourceLabel)
                        .font(.body.monospaced())
                        .foregroundStyle(AlbumenTheme.ink)
                        .textSelection(.enabled)
                    Text("Read only")
                        .font(.caption.weight(.semibold))
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                        .background(AlbumenTheme.select.opacity(0.45), in: Capsule())
                        .foregroundStyle(AlbumenTheme.ink)
                    Text("Albumen keeps its own files in its data folder.")
                        .foregroundStyle(AlbumenTheme.mute)
                    TranscriptionStatusLine(model: model)
                    LanStayAvailableToggle()
                    HStack {
                        Button(model.sourceLabel.isEmpty ? "Choose photo folder…" : "Change photo folder…", action: chooseFolder)
                            .buttonStyle(.bordered)
                        Button("Rescan") { Task { await model.rescan() } }
                            .buttonStyle(.bordered)
                            .disabled(model.sourceLabel.isEmpty || model.busy)
                    }
                }
            case .advanced:
                VStack(alignment: .leading, spacing: 16) {
                    Text("Agents")
                        .font(.headline)
                        .foregroundStyle(AlbumenTheme.ink)
                    AgentsPanel()
                        .frame(minHeight: 180)
                    Text("Diagnostics")
                        .font(.headline)
                        .foregroundStyle(AlbumenTheme.ink)
                    DiagnosticsPanel()
                        .frame(minHeight: 180)
                    AppVersionLabel()
                }
        }
    }
}
#endif

#if os(macOS)
enum MacFolderPanel {
    /// A folder the person picked. The panel is app-modal, so Open reaches this caller.
    static func choose(message: String) -> String? {
        chooseURL(message: message).flatMap { DirectoryChoice.normalize($0.path) }
    }

    /// The original URL carries the permission granted by the panel.
    static func chooseURL(message: String) -> URL? {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = "Open"
        panel.message = message
        if let initial = ProcessInfo.processInfo.environment["ALBUMEN_PICKER_DIRECTORY"], !initial.isEmpty {
            panel.directoryURL = URL(fileURLWithPath: initial, isDirectory: true)
        }
        guard panel.runModal() == .OK else { return nil }
        return panel.url
    }
}
#endif

/// How the phone backup is going, including a visible reason when it cannot run.
/// On iPhone the summary row opens the Upload Queue screen, also when nothing is waiting.
struct PhoneBackupSummary: View {
    @ObservedObject var board: BackupBoard
    var model: LibraryModel? = nil

    var body: some View {
        let record = board.phoneBackup
        let states = Array(record.items.values)
        let queued = states.filter { if case .queued = $0 { return true } else { return false } }.count
        let sending = states.filter { $0 == .backingUp }.count
        let failed = states.filter { if case .failed = $0 { return true } else { return false } }.count
        VStack(alignment: .leading, spacing: 4) {
            #if os(iOS)
            if let model {
                BackupNoticeButton(
                    model: model,
                    notice: BackupNotice.make(record: record),
                    identifier: "backup-progress",
                    autoOpenFromEnvironment: true
                )
            } else {
                if let problem = record.problem, !problem.isEmpty {
                    let notice = BackupNotice.make(record: record)
                    Label(notice.text, systemImage: notice.symbol)
                        .foregroundStyle(Color(red: 0.95, green: 0.72, blue: 0.32))
                        .accessibilityIdentifier("backup-problem")
                }
                if queued + sending + failed > 0 {
                    Text("Queued \(queued) · Backing up \(sending) · Failed \(failed)")
                        .foregroundStyle(AlbumenTheme.mute)
                        .accessibilityIdentifier("backup-progress")
                }
            }
            #else
            if let problem = record.problem, !problem.isEmpty {
                Label("Backup stopped: \(problem)", systemImage: "exclamationmark.triangle")
                    .foregroundStyle(Color(red: 0.95, green: 0.72, blue: 0.32))
                    .accessibilityIdentifier("backup-problem")
            }
            if queued + sending + failed > 0 {
                Text("Queued \(queued) · Backing up \(sending) · Failed \(failed)")
                    .foregroundStyle(AlbumenTheme.mute)
                    .accessibilityIdentifier("backup-progress")
            }
            #endif
        }
        .font(.caption)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

struct DevicesRolesSheet: View {
    @ObservedObject var model: LibraryModel
    var showsChrome = true
    @Environment(\.dismiss) private var dismiss
    @State private var host: DeviceProfile
    /// This phone's own card, read from device-roles.json before any network call.
    @State private var ownPhone: DeviceProfile?
    @State private var macAnswered = false
    /// The paired Mac's card while it is away, from the cache or the pairing record.
    @State private var offlineMac: DeviceProfile?
    @State private var offlineMacFromCache = false
    @State private var syncNote: String?
    @State private var archiveFree: Int64?

    init(model: LibraryModel, showsChrome: Bool = true) {
        self.model = model
        self.showsChrome = showsChrome
        var start = DeviceProfile(
            id: "",
            deviceName: DeviceIdentity.machineName,
            deviceType: DeviceIdentity.machineType,
            roles: model.pairedDevice == nil ? .macLibrary : .pairedPhone,
            archiveDirectory: nil,
            sourceDirectory: nil,
            viewerLibrary: nil,
            isLocal: true
        )
        var own: DeviceProfile?
        if let directory = try? AlbumenDataFolder.root() {
            if let paired = model.pairedDevice {
                own = PhoneDeviceCard.ownProfile(directory: directory, deviceID: paired.deviceID)
            } else {
                start = DeviceRoleStore.loadProfile(directory: directory, fallback: .macLibrary)
                start.isLocal = true
                if !DeviceRoleTarget.isReal(start.id),
                   let saved = try? String(contentsOf: directory.appendingPathComponent("device-id"), encoding: .utf8) {
                    start.id = saved.trimmingCharacters(in: .whitespacesAndNewlines)
                }
            }
        } else if let paired = model.pairedDevice {
            start.id = paired.deviceID
            own = start
        }
        _host = State(initialValue: start)
        _ownPhone = State(initialValue: own)
        if let paired = model.pairedDevice {
            let directory = try? AlbumenDataFolder.root()
            _offlineMac = State(initialValue: PairedMacCache.offlineCard(
                directory: directory,
                hostID: paired.hostID,
                libraryName: paired.libraryName
            ))
            _offlineMacFromCache = State(initialValue: directory.flatMap { PairedMacCache.load(directory: $0) } != nil)
        }
    }
    @State private var paired: [DeviceProfile] = []
    @State private var backedUp = false
    @State private var nameDrafts: [String: String] = [:]
    @State private var directoryError: String?
    @State private var directoryRevision = 0

    var body: some View {
        #if os(iOS)
        backupNoticeHostContent.backupQueueHost(model: model)
        #else
        backupNoticeHostContent
        #endif
    }

    private var backupNoticeHostContent: some View {
        Group {
            if showsChrome {
                NavigationStack {
                    directoryList
                        .navigationTitle("Devices & Roles")
                        #if os(iOS)
                        .navigationBarTitleDisplayMode(.inline)
                        #endif
                        .toolbar {
                            Button("Done") { dismiss() }
                        }
                }
                .desktopMinSize(width: 480, height: 560)
            } else {
                directoryList
            }
        }
        .task { await reload() }
    }

    /// The Mac card, online or, when the Mac is away, from its last known entry.
    private var macCardIsArchive: Bool {
        if macAnswered { return host.roles.archive }
        return offlineMac?.roles.archive ?? false
    }

    /// Name of the device that keeps the archive, for the Source row.
    private var archiveDeviceName: String? {
        if let own = ownPhone, own.roles.archive { return own.deviceName }
        if macAnswered, host.roles.archive { return host.deviceName }
        if !macAnswered, let away = offlineMac, away.roles.archive { return away.deviceName }
        if let other = paired.first(where: { $0.roles.archive && $0.id != ownPhone?.id }) { return other.deviceName }
        return nil
    }

    private func phoneCard(_ own: DeviceProfile) -> some View {
        deviceCard(profile: own, local: true, archiveName: archiveDeviceName) { updated in
            ownPhone?.roles = updated
            if var changed = ownPhone {
                changed.roles = updated
                Task { await save(changed) }
            }
        }
    }

    @ViewBuilder
    private var macCard: some View {
        if macAnswered {
            deviceCard(profile: host, local: false, archiveBadge: host.roles.archive) { updated in
                host.roles = updated
                Task { await save(host) }
            }
        } else if let away = offlineMac {
            deviceCard(profile: away, local: false, archiveBadge: away.roles.archive) { updated in
                var edited = away
                edited.roles = updated
                offlineMac = edited
                Task { await save(edited) }
            }
            Text(offlineMacFromCache ? PairedMacCache.offlineNote : PairedMacCache.pairingNote)
                .font(.caption)
                .foregroundStyle(AlbumenTheme.mute)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("mac-offline-note")
        }
    }

    private var directoryList: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 22) {
                #if os(macOS)
                if model.pairedDevice == nil {
                    MacLibraryFolderRow(model: model)
                    Divider()
                }
                #endif
                if let own = ownPhone {
                    if macCardIsArchive {
                        macCard
                        phoneCard(own)
                    } else {
                        phoneCard(own)
                        macCard
                    }
                } else {
                    deviceCard(profile: host, local: model.pairedDevice == nil) { updated in
                        host.roles = updated
                        Task { await save(host) }
                    }
                }
                ForEach(paired.filter { $0.id != ownPhone?.id }) { device in
                    deviceCard(profile: device, local: model.pairedDevice?.deviceID == device.id) { updated in
                        if let index = paired.firstIndex(where: { $0.id == device.id }) {
                            paired[index].roles = updated
                            Task { await save(paired[index]) }
                        }
                    }
                }
                if let syncNote {
                    Text(syncNote)
                        .font(.caption)
                        .foregroundStyle(AlbumenTheme.mute)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .accessibilityIdentifier("roles-sync-note")
                }
                if let directoryError {
                    Text(directoryError)
                        .font(.caption)
                        .foregroundStyle(AlbumenTheme.ink)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                if let line = backupLine {
                    Text("Backup")
                        .font(.headline)
                        .foregroundStyle(AlbumenTheme.ink)
                    Text(line)
                        .foregroundStyle(AlbumenTheme.ink)
                    PhoneBackupSummary(board: model.backup, model: model)
                    if host.roles.archive, let folder = host.archiveDirectory, !folder.isEmpty {
                        Button("Back up now") {
                            #if os(iOS)
                            if let paired = model.pairedDevice {
                                PhoneBackupRunner.shared.backUpNow()
                            }
                            #endif
                        }
                        .buttonStyle(.bordered)
                        #if os(iOS)
                        Toggle("Automatic backup on Wi-Fi", isOn: Binding(
                            get: { model.backup.phoneBackup.automatic },
                            set: { PhoneBackupRunner.shared.setAutomatic($0) }
                        ))
                        .accessibilityIdentifier("automatic-backup")
                        #endif
                    }
                }
                #if os(iOS)
                if backupLine == nil, model.pairedDevice != nil {
                    // The upload queue stays reachable even while the Backup section is not shown.
                    Text("Backup")
                        .font(.headline)
                        .foregroundStyle(AlbumenTheme.ink)
                    PhoneBackupSummary(board: model.backup, model: model)
                }
                if model.pairedDevice != nil {
                    // Keep remote connection settings available while the library computer is unreachable.
                    RemoteSyncSettingsSection(model: model)
                }
                #endif
            }
            .padding(showsChrome ? 20 : 0)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            AppVersionLabel()
                .padding(.horizontal, 20)
                .padding(.vertical, 8)
                .background(AlbumenTheme.canvas)
        }
        .background(AlbumenTheme.canvas)
    }

    private var backupLine: String? {
        let sender = model.pairedDevice == nil ? host : (paired.first { $0.id == model.pairedDevice?.deviceID } ?? host)
        return RoleGate.backupStatus(
            source: sender.roles,
            archive: host.roles,
            archiveName: host.deviceName,
            archiveDirectory: host.archiveDirectory,
            backedUp: backedUp
        )
    }

    private func deviceCard(
        profile: DeviceProfile,
        local: Bool,
        readOnly: Bool = false,
        archiveBadge: Bool = false,
        archiveName: String? = nil,
        changed: @escaping (DeviceRoles) -> Void
    ) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                TextField("Name", text: nameDraft(profile))
                    .disabled(readOnly)
                    .font(.headline)
                    .foregroundStyle(AlbumenTheme.ink)
                    .textFieldStyle(.plain)
                    .onSubmit { commitName(profile) }
                Text(DeviceIdentity.label(profile.deviceType))
                    .font(.caption.weight(.semibold))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(AlbumenTheme.select.opacity(0.45), in: Capsule())
                    .foregroundStyle(AlbumenTheme.ink)
                Spacer(minLength: 12)
                if archiveBadge {
                    Text("Archive")
                        .font(.caption.weight(.semibold))
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                        .background(AlbumenTheme.select.opacity(0.25), in: Capsule())
                        .foregroundStyle(AlbumenTheme.ink)
                        .accessibilityIdentifier("archive-badge")
                }
                if !profile.isLocal && !readOnly {
                    Button("Remove") {
                        Task { await remove(profile.id) }
                    }
                    .buttonStyle(.bordered)
                }
            }
            if !PhoneDeviceCard.shownID(profile.id).isEmpty {
                Text(PhoneDeviceCard.shownID(profile.id))
                    .font(.caption.monospaced())
                    .foregroundStyle(AlbumenTheme.mute)
            }
            DeviceRoleToggles(
                roles: binding(profile, changed: changed),
                changed: { _ in },
                sourceDetail: sourceRowDetail(profile)
            )
                .disabled(readOnly)
            if profile.roles.archive {
                directoryRow(
                    title: "Backup destination (optional)",
                    value: ownPhone?.id == profile.id
                        ? "Albumen's own folder on this iPhone, archive"
                        : DeviceCardText.archiveDirectoryLabel(
                            profile.archiveDirectory,
                            library: profile.viewerLibrary
                        ),
                    hint: DeviceCardText.archiveHint(
                        directory: profile.archiveDirectory,
                        phoneArchive: ownPhone?.id == profile.id
                    ),
                    choose: archiveChooser(local: local)
                )
                if let own = ownPhone, own.id == profile.id {
                    Text(archiveSpaceLine)
                        .font(.caption)
                        .foregroundStyle(AlbumenTheme.mute)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityIdentifier("archive-space")
                }
            }
            if profile.roles.source {
                directoryRow(
                    title: "Source",
                    value: sourceValue(profile),
                    hint: sourceHint(profile),
                    choose: sourceChooser(local: local, type: profile.deviceType)
                )
            }
            if profile.roles.viewer {
                directoryRow(
                    title: "Viewer",
                    value: DeviceCardText.viewerValue(
                        library: profile.viewerLibrary,
                        deviceType: profile.deviceType,
                        hostName: pairedHostName
                    ),
                    hint: DeviceCardText.viewerHint(
                        deviceType: profile.deviceType,
                        archiveDirectory: profile.archiveDirectory,
                        viewerLibrary: profile.viewerLibrary,
                        hostName: pairedHostName
                    ),
                    choose: nil,
                    monospaced: !DeviceCardText.isHandheld(profile.deviceType)
                )
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func archiveChooser(local: Bool) -> (() -> Void)? {
        #if os(macOS)
        if local && model.pairedDevice == nil {
            return {
                guard let url = MacFolderPanel.chooseURL(message: "Choose where backups from your devices are saved. You can choose the photo folder itself; backups are added there as verified copies in year and day folders, and your existing photos are never changed.") else { return }
                chooseMacRoleFolder(url, kind: .archive)
            }
        }
        #endif
        return nil
    }

    #if os(macOS)
    private func chooseMacRoleFolder(_ url: URL, kind: MacRoleFolders.Kind) {
        do {
            let directory = try AlbumenDataFolder.root()
            var saved = try MacRoleFolders.shared.save(
                url,
                kind: kind,
                directory: directory,
                sandboxed: LibraryBookmark.isSandboxed,
                library: LanHost.shared.library ?? model.selectedLibrary
            )
            saved.viewerLibrary = host.viewerLibrary
            saved.isLocal = true
            directoryRevision += 1
            if LibraryBookmark.isSandboxed {
                LanHost.shared.restartForFolderAccess()
            }
            host = saved
            directoryError = nil
        } catch {
            directoryError = error.localizedDescription
            ActivityLog.append(level: "error", message: "could not save a device folder: " + error.localizedDescription)
        }
    }
    #endif

    private func sourceChooser(local: Bool, type: String) -> (() -> Void)? {
        #if os(macOS)
        if local && model.pairedDevice == nil && type == "mac" {
            return {
                guard let url = MacFolderPanel.chooseURL(message: "New photos and videos come from this folder.") else { return }
                chooseMacRoleFolder(url, kind: .source)
            }
        }
        #endif
        return nil
    }

    /// The Source toggle's own line names the archive this device sends to.
    private func sourceRowDetail(_ profile: DeviceProfile) -> String? {
        guard profile.roles.source, !profile.roles.archive,
              let archiveName = archiveDeviceName, !archiveName.isEmpty
        else { return nil }
        return "Sends to \(archiveName)"
    }

    private func sourceHint(_ profile: DeviceProfile) -> String {
        let from = profile.deviceType == "iphone" || profile.deviceType == "ipad"
            ? "New photos and videos come from the Photos library."
            : "Choose the folder that holds new photos and videos."
        guard profile.roles.source, !profile.roles.archive, let archiveName = archiveDeviceName, !archiveName.isEmpty
        else { return from }
        return "Sends to \(archiveName). \(from)"
    }

    private func sourceValue(_ profile: DeviceProfile) -> String {
        if let path = profile.sourceDirectory, !path.isEmpty {
            return path
        }
        if profile.deviceType == "iphone" || profile.deviceType == "ipad" {
            return "Photos library"
        }
        return "Not chosen yet"
    }

    /// The name of the Mac (or other device) whose library a paired phone browses.
    private var pairedHostName: String? {
        guard model.pairedDevice != nil else { return nil }
        if macAnswered, !host.deviceName.isEmpty { return host.deviceName }
        if let away = offlineMac, !away.deviceName.isEmpty { return away.deviceName }
        if let name = model.pairedDevice?.libraryName, !name.isEmpty { return name }
        return nil
    }

    private func directoryRow(title: String, value: String, hint: String, choose: (() -> Void)?, monospaced: Bool = true) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(AlbumenTheme.ink)
                .frame(maxWidth: .infinity, alignment: .leading)
            Text(value)
                .font(monospaced ? .caption.monospaced() : .caption)
                .foregroundStyle(AlbumenTheme.mute)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let choose {
                Button("Choose…", action: choose)
                    .buttonStyle(.bordered)
            }
            Text(hint)
                .font(.caption2)
                .foregroundStyle(AlbumenTheme.mute)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.vertical, 4)
    }

    private func binding(_ profile: DeviceProfile, changed: @escaping (DeviceRoles) -> Void) -> Binding<DeviceRoles> {
        Binding(
            get: {
                if let own = ownPhone, own.id == profile.id {
                    return own.roles
                }
                if host.id == profile.id {
                    return host.roles
                }
                return paired.first { $0.id == profile.id }?.roles ?? profile.roles
            },
            set: { updated in
                changed(updated)
            }
        )
    }

    private var archiveSpaceLine: String {
        var line = "Archive copies are kept in Albumen's own folder on this iPhone, apart from the Photos library."
        if let archiveFree {
            line += " \(ByteCountText.line(Int(archiveFree))) free."
        }
        return line
    }

    /// Prepare the phone archive folder and read the free space.
    private func refreshPhoneArchive() {
        guard ownPhone != nil, let directory = try? AlbumenDataFolder.root() else { return }
        if ownPhone?.roles.archive == true {
            do {
                let folder = try PhoneDeviceCard.prepareArchive(in: directory)
                ownPhone?.archiveDirectory = folder.path
            } catch {
                directoryError = "Albumen could not create its archive folder on this iPhone."
            }
        }
        archiveFree = PhoneDeviceCard.freeBytes(at: directory)
    }

    private func reload() async {
        let revision = directoryRevision
        if let paired = model.pairedDevice, let directory = try? AlbumenDataFolder.root() {
            // Until the server answers, show the last record it returned for this phone.
            if var cached = PairedPhoneCache.load(directory: directory), cached.id == paired.deviceID {
                if let shown = ownPhone, shown.roles.archive { cached.archiveDirectory = shown.archiveDirectory }
                ownPhone = cached
            } else if var own = ownPhone {
                own.rolesKnown = false
                ownPhone = own
            }
            refreshPhoneArchive()
        }
        if model.pairedDevice == nil {
            host.deviceName = DeviceIdentity.machineName
            host.deviceType = DeviceIdentity.machineType
        }
        if let directory = try? AlbumenDataFolder.root() {
            let stored = DeviceRoleStore.loadProfile(
                directory: directory,
                fallback: model.pairedDevice == nil ? .macLibrary : .pairedPhone
            )
            if model.pairedDevice == nil {
                host = stored
                host.isLocal = true
                if !DeviceRoleTarget.isReal(host.id),
                   let saved = try? String(contentsOf: directory.appendingPathComponent("device-id"), encoding: .utf8) {
                    host.id = saved.trimmingCharacters(in: .whitespacesAndNewlines)
                }
                if host.deviceName.isEmpty {
                    host.deviceName = DeviceIdentity.machineName
                }
                host.deviceType = "mac"
            }
        }
        guard let (base, token) = credentials(),
              let request = RemoteLibraryRequest.devices(base: base, token: token),
              let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200,
              let directory = DeviceDirectory.parse(data)
        else { return }
        guard revision == directoryRevision else { return }
        host = directory.host
        paired = directory.paired
        if let pairedDevice = model.pairedDevice {
            macAnswered = true
            if let folder = try? AlbumenDataFolder.root() {
                try? PairedMacCache.save(directory.host, directory: folder)
                offlineMac = directory.host
                offlineMacFromCache = true
            }
            if let remote = directory.paired.first(where: { $0.id == pairedDevice.deviceID }) {
                ownPhone = remote
                if let folder = try? AlbumenDataFolder.root() {
                    try? PairedPhoneCache.save(remote, directory: folder)
                }
            } else if var own = ownPhone {
                own.rolesKnown = false
                ownPhone = own
            }
            await syncPendingRoles()
        }
    }

    private func nameDraft(_ profile: DeviceProfile) -> Binding<String> {
        Binding(
            get: { nameDrafts[profile.id] ?? profile.deviceName },
            set: { nameDrafts[profile.id] = $0 }
        )
    }

    private func commitName(_ profile: DeviceProfile) {
        let name = (nameDrafts[profile.id] ?? profile.deviceName)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return }
        if let own = ownPhone, own.id == profile.id {
            ownPhone?.deviceName = name
            if let own = ownPhone {
                Task { await save(own) }
            }
            return
        }
        if profile.isLocal {
            host.deviceName = name
            Task { await save(host) }
            return
        }
        guard let index = paired.firstIndex(where: { $0.id == profile.id }) else { return }
        paired[index].deviceName = name
        let updated = paired[index]
        Task { await save(updated) }
    }

    private func remove(_ id: String) async {
        guard let (base, token) = credentials(),
              let request = RemoteLibraryRequest.removeDevice(base: base, token: token, deviceID: id)
        else { return }
        _ = try? await URLSession.shared.data(for: request)
        paired.removeAll { $0.id == id }
        await reload()
    }

    /// Apply one explicit toggle to the device whose card was toggled.
    /// The write is addressed by that device's real id and carries the version
    /// the card was showing, so a stale edit cannot overwrite a newer one.
    private func save(_ profile: DeviceProfile) async {
        var profile = profile
        #if os(macOS)
        if model.pairedDevice == nil && profile.isLocal && credentials() == nil {
            do {
                var saved = try MacRoleFolders.shared.saveOfflineProfile(profile, directory: AlbumenDataFolder.root())
                saved.viewerLibrary = profile.viewerLibrary
                directoryRevision += 1
                host = saved
                directoryError = nil
            } catch {
                directoryError = error.localizedDescription
                await reload()
            }
            return
        }
        #endif
        guard DeviceRoleTarget.isReal(profile.id) else {
            directoryError = "This device has no stable id yet, so its roles were not changed."
            return
        }
        let pairedPhone = model.pairedDevice
        let isOwnPhone = pairedPhone != nil && profile.id == pairedPhone?.deviceID
        let directory = try? AlbumenDataFolder.root()
        if isOwnPhone, profile.roles.archive, let directory {
            do {
                profile.archiveDirectory = try PhoneDeviceCard.prepareArchive(in: directory).path
            } catch {
                directoryError = "Albumen could not create its archive folder on this iPhone."
                return
            }
        }
        func queueEdit() {
            guard let directory else {
                directoryError = "\(ConnectionCopy.hostAtStart(model.libraryHostName)) could not be reached to save these roles."
                return
            }
            let edit = PendingRoleEdit(
                targetID: profile.id,
                baseVersion: profile.rolesVersion,
                roles: profile.roles,
                deviceName: profile.deviceName,
                deviceType: profile.deviceType
            )
            try? PendingRoleEdits.enqueue(edit, directory: directory)
            syncNote = "Saved on this device. It will sync when \(ConnectionCopy.host(model.libraryHostName)) is available."
        }
        directoryRevision += 1
        let savingRevision = directoryRevision
        guard let (base, token) = credentials(),
              let request = RemoteLibraryRequest.updateDevice(
                base: base,
                token: token,
                profile: profile,
                baseVersion: profile.rolesVersion
              )
        else {
            if pairedPhone != nil { queueEdit() }
            return
        }
        do {
            let (data, response) = try await URLSession.shared.data(for: request)
            guard let http = response as? HTTPURLResponse else {
                if pairedPhone != nil { queueEdit() }
                return
            }
            if http.statusCode == 409 {
                directoryError = "These roles were changed on another device. The newer roles are shown."
                if let answer = DeviceDirectory.parse(data) {
                    applyDirectory(answer)
                } else {
                    await reload()
                }
                return
            }
            guard http.statusCode == 200, let answer = DeviceDirectory.parse(data) else {
                if pairedPhone != nil, http.statusCode >= 500 {
                    queueEdit()
                } else {
                    directoryError = Self.note(from: data)
                }
                return
            }
            directoryError = nil
            syncNote = nil
            if savingRevision == directoryRevision {
                applyDirectory(answer)
            } else {
                await reload()
            }
            if isOwnPhone, let directory {
                var own = profile
                if let remote = answer.paired.first(where: { $0.id == profile.id }) {
                    own = remote
                }
                try? DeviceRoleStore.saveProfile(own, directory: directory)
            }
            if isOwnPhone {
                model.viewingPaused = !profile.roles.viewer
                if !profile.roles.viewer {
                    model.status = RoleGate.viewerOff
                }
            }
        } catch {
            if pairedPhone != nil {
                queueEdit()
            } else {
                directoryError = "These roles could not be saved."
            }
        }
    }

    /// Show exactly the records the server returned.
    private func applyDirectory(_ answer: DeviceDirectory) {
        host = answer.host
        paired = answer.paired
        guard let pairedDevice = model.pairedDevice else { return }
        macAnswered = true
        if let folder = try? AlbumenDataFolder.root() {
            try? PairedMacCache.save(answer.host, directory: folder)
        }
        offlineMac = answer.host
        offlineMacFromCache = true
        if let remote = answer.paired.first(where: { $0.id == pairedDevice.deviceID }) {
            ownPhone = remote
            if let folder = try? AlbumenDataFolder.root() {
                try? PairedPhoneCache.save(remote, directory: folder)
            }
        } else if var own = ownPhone {
            own.rolesKnown = false
            ownPhone = own
        }
        refreshPhoneArchive()
    }

    /// Send edits queued while the Mac was away, each to its own target id
    /// with the version it was based on. A conflict is shown, not resolved.
    private func syncPendingRoles() async {
        guard model.pairedDevice != nil,
              let directory = try? AlbumenDataFolder.root(),
              let (base, token) = credentials()
        else { return }
        var remaining: [PendingRoleEdit] = []
        var conflict = false
        for edit in PendingRoleEdits.load(directory: directory) {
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
            guard let (data, response) = try? await URLSession.shared.data(for: request),
                  let http = response as? HTTPURLResponse
            else {
                remaining.append(edit)
                continue
            }
            if http.statusCode == 409 {
                conflict = true
                if let answer = DeviceDirectory.parse(data) { applyDirectory(answer) }
                continue
            }
            if http.statusCode != 200 {
                remaining.append(edit)
            } else if let answer = DeviceDirectory.parse(data) {
                applyDirectory(answer)
            }
        }
        try? PendingRoleEdits.save(remaining, directory: directory)
        if conflict {
            syncNote = "A roles change made while away was not applied, because that device was changed since."
        } else if remaining.isEmpty {
            syncNote = nil
        }
    }

    private static func note(from data: Data) -> String {
        if let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
           let error = object["error"] as? String {
            let trimmed = error.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                return trimmed
            }
        }
        return "\(ConnectionCopy.hostAtStart(LibraryHostName.paired())) could not save these roles."
    }

    private func credentials() -> (String, String)? {
        if let paired = model.pairedDevice {
            return (paired.baseURL, paired.token)
        }
        if let status = LanServerStatus.current() {
            #if os(macOS)
            if status.pid > 1 && kill(pid_t(status.pid), 0) != 0 && errno != EPERM {
                return nil
            }
            #endif
            return (status.loopbackBase, status.adminToken)
        }
        return nil
    }
}

struct SmartAlbumSheet: View {
    @ObservedObject var model: LibraryModel
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var matchAll = true
    @State private var field = "rating"
    @State private var value = "4"
    @State private var fromDay = "2020-01-01"
    @State private var toDay = "2020-12-31"
    @State private var rules: [SmartRule] = []
    #if os(macOS)
    @State private var looksLike = ""
    @State private var looksThreshold = "0.22"
    #endif

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Smart Album")
                .font(.headline)
                .foregroundStyle(AlbumenTheme.ink)
            TextField("Name", text: $name)
                .textFieldStyle(.roundedBorder)
            Picker("Match", selection: $matchAll) {
                Text("All rules").tag(true)
                Text("Any rule").tag(false)
            }
            .pickerStyle(.segmented)
            Picker("Field", selection: $field) {
                ForEach(SmartRules.fields, id: \.self) { item in
                    Text(item).tag(item)
                }
            }
            if field == "date" {
                TextField("From", text: $fromDay)
                TextField("To", text: $toDay)
            } else {
                TextField("Value", text: $value)
            }
            Button("Add Rule") {
                if let rule = makeRule() { rules.append(rule) }
            }
            #if os(macOS)
            TextField("Looks like…", text: $looksLike)
                .textFieldStyle(.roundedBorder)
            TextField("Threshold", text: $looksThreshold)
                .textFieldStyle(.roundedBorder)
            Button("Add Look") {
                if let rule = makeLook() { rules.append(rule) }
            }
            #endif
            ForEach(Array(rules.enumerated()), id: \.offset) { _, rule in
                Text(rule.summary)
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
            }
            #if os(iOS)
            Text("A smart album stores its rules. This iPhone shows them and can add a new one.")
                .font(.caption)
                .foregroundStyle(AlbumenTheme.mute)
            if rules.contains(where: { $0.field == "semantic" }) {
                Text("Looks like… is shown as it was saved.")
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
            }
            #endif
            HStack {
                Button("Cancel") { dismiss() }
                Spacer()
                Button("Create") {
                    var draft = rules
                    #if os(macOS)
                    if draft.isEmpty,
                       !looksLike.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                       let look = makeLook() {
                        draft = [look]
                    } else if draft.isEmpty, let rule = makeRule() {
                        draft = [rule]
                    }
                    #else
                    if draft.isEmpty, let rule = makeRule() { draft = [rule] }
                    #endif
                    let albumName = name
                    let all = matchAll
                    Task {
                        await model.createSmartAlbum(name: albumName, matchAll: all, rules: draft)
                        dismiss()
                    }
                }
                .buttonStyle(.borderedProminent)
            }
        }
        .padding(20)
        .desktopMinSize(width: 360)
        .background(AlbumenTheme.canvas)
    }

    private func makeRule() -> SmartRule? {
        let rule: SmartRule
        switch field {
        case "rating":
            rule = SmartRule(field: "rating", cmp: "gte", value: value, from: "", to: "")
        case "favorite", "flagged":
            let flag = value == "false" ? "false" : "true"
            rule = SmartRule(field: field, cmp: "eq", value: flag, from: "", to: "")
        case "date":
            rule = SmartRule(field: "date", cmp: "range", value: "", from: fromDay, to: toDay)
        case "media":
            rule = SmartRule(field: "media", cmp: "eq", value: value, from: "", to: "")
        default:
            rule = SmartRule(field: field, cmp: "contains", value: value, from: "", to: "")
        }
        return SmartRules.valid(rule) ? rule : nil
    }

    #if os(macOS)
    private func makeLook() -> SmartRule? {
        let rule = SmartRule(
            field: "semantic",
            cmp: "gte",
            value: looksLike,
            from: looksThreshold.trimmingCharacters(in: .whitespacesAndNewlines),
            to: ""
        )
        return SmartRules.valid(rule) ? rule : nil
    }
    #endif
}

#if os(iOS)
import Photos

/// Plays one movie on iPhone with its own controls: play and pause, a
/// scrubber, the time, and sound. It starts paused on the first frame and
/// plays with sound when the person taps play, even with the silent switch on,
/// the way Photos does. A movie from the Mac streams with HTTP range requests,
/// so the first frames show before the file has downloaded.
@MainActor
final class VideoController: ObservableObject {
    @Published private(set) var player: AVPlayer?
    @Published private(set) var isPlaying = false
    @Published private(set) var ready = false
    @Published private(set) var position: Double = 0
    @Published private(set) var duration: Double = 0
    @Published private(set) var failure: String?
    @Published var scrubbing = false

    private var timeObserver: Any?
    private var statusObservation: NSKeyValueObservation?
    private var rateObservation: NSKeyValueObservation?
    private var endObserver: NSObjectProtocol?
    private var watchdog: Task<Void, Never>?
    private var failureText = VideoCopy.macUnreachable
    private var jumpGeneration = 0
    /// While a transcript seek is pending, whether the video should play when it finishes.
    @Published private var jumpAutoplay: Bool? = nil

    /// What the play and pause controls show, including during a transcript seek.
    var showsPlaying: Bool { jumpAutoplay ?? isPlaying }

    func load(_ source: MediaSource) async {
        failure = nil
        ready = false
        let item: AVPlayerItem?
        switch source {
        case let .file(url):
            failureText = VideoCopy.phoneUnavailable
            item = AVPlayerItem(url: url)
        case let .remote(url, token):
            failureText = VideoCopy.macUnreachable
            let options: [String: Any] = [MediaPlayback.httpHeaderFieldsKey: MediaPlayback.assetHeaderFields(token: token)]
            item = AVPlayerItem(asset: AVURLAsset(url: url, options: options))
        case let .phoneAsset(localID):
            failureText = VideoCopy.phoneUnavailable
            item = await Self.phoneItem(localID)
        case let .phoneLive(localID):
            failureText = VideoCopy.phoneUnavailable
            item = await Self.phoneLiveItem(localID)
        }
        guard let item else {
            failure = failureText
            return
        }
        attach(item)
    }

    private static func phoneItem(_ localID: String) async -> AVPlayerItem? {
        let found = PHAsset.fetchAssets(withLocalIdentifiers: [localID], options: nil)
        guard let asset = found.firstObject else { return nil }
        let options = PHVideoRequestOptions()
        options.isNetworkAccessAllowed = true
        options.deliveryMode = .automatic
        return await withCheckedContinuation { continuation in
            PHImageManager.default().requestPlayerItem(forVideo: asset, options: options) { item, _ in
                continuation.resume(returning: item)
            }
        }
    }

    /// The paired movie of a Live Photo on this iPhone. Photos keeps it as a
    /// separate resource, so it is copied into Albumen's own cache and played
    /// from there. The Photos library is only read.
    private static func phoneLiveItem(_ localID: String) async -> AVPlayerItem? {
        let found = PHAsset.fetchAssets(withLocalIdentifiers: [localID], options: nil)
        guard let asset = found.firstObject else { return nil }
        let resources = PHAssetResource.assetResources(for: asset)
        guard let movie = resources.first(where: { $0.type == .pairedVideo })
            ?? resources.first(where: { $0.type == .fullSizePairedVideo })
        else { return nil }
        guard let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first else { return nil }
        let folder = caches.appendingPathComponent("albumen-live", isDirectory: true)
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let safe = localID.replacingOccurrences(of: "/", with: "_")
        let url = folder.appendingPathComponent(safe + ".mov")
        if !FileManager.default.fileExists(atPath: url.path) {
            let options = PHAssetResourceRequestOptions()
            options.isNetworkAccessAllowed = true
            let ok = await withCheckedContinuation { (continuation: CheckedContinuation<Bool, Never>) in
                PHAssetResourceManager.default().writeData(for: movie, toFile: url, options: options) { error in
                    continuation.resume(returning: error == nil)
                }
            }
            if !ok {
                try? FileManager.default.removeItem(at: url)
                return nil
            }
        }
        return AVPlayerItem(url: url)
    }

    private func attach(_ item: AVPlayerItem) {
        // A new player replaces any transcript seek still pending on the old one.
        jumpGeneration += 1
        jumpAutoplay = nil
        let player = AVPlayer(playerItem: item)
        player.automaticallyWaitsToMinimizeStalling = true
        self.player = player
        statusObservation = item.observe(\.status, options: [.initial, .new]) { [weak self] item, _ in
            Task { @MainActor in
                guard let self else { return }
                switch item.status {
                case .readyToPlay:
                    self.ready = true
                    self.failure = nil
                    let length = item.duration.seconds
                    self.duration = length.isFinite ? length : 0
                case .failed:
                    self.failure = self.failureText
                default:
                    break
                }
            }
        }
        rateObservation = player.observe(\.timeControlStatus, options: [.new]) { [weak self] player, _ in
            Task { @MainActor in
                self?.isPlaying = player.timeControlStatus != .paused
            }
        }
        timeObserver = player.addPeriodicTimeObserver(
            forInterval: CMTime(seconds: 0.25, preferredTimescale: 600),
            queue: .main
        ) { [weak self] time in
            Task { @MainActor in
                guard let self, !self.scrubbing else { return }
                self.position = time.seconds.isFinite ? time.seconds : 0
                if self.duration == 0, let length = self.player?.currentItem?.duration.seconds, length.isFinite {
                    self.duration = length
                }
            }
        }
        endObserver = NotificationCenter.default.addObserver(
            forName: .AVPlayerItemDidPlayToEndTime,
            object: item,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor in
                guard let self else { return }
                self.player?.seek(to: .zero)
                self.position = 0
                self.player?.pause()
            }
        }
        // A Mac that is off or out of reach never answers. Say so plainly
        // instead of leaving a spinner.
        watchdog = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 12_000_000_000)
            guard let self, !Task.isCancelled, !self.ready, self.failure == nil else { return }
            self.failure = self.failureText
        }
    }

    /// Starts playback at `seconds`, used when a transcript search hit opens
    /// the video at the moment the words were spoken.
    func play(from seconds: Double) {
        guard let player else { return }
        let target = max(0, seconds)
        position = target
        Self.activateSound()
        jumpGeneration += 1
        let generation = jumpGeneration
        jumpAutoplay = true
        player.seek(
            to: CMTime(seconds: target, preferredTimescale: 600),
            toleranceBefore: .zero,
            toleranceAfter: .zero
        ) { [weak self] finished in
            Task { @MainActor in
                guard let self, let current = self.player, current === player,
                      self.jumpGeneration == generation,
                      let shouldPlay = self.jumpAutoplay else { return }
                self.jumpAutoplay = nil
                if shouldPlay {
                    current.play()
                } else {
                    current.pause()
                }
                let now = current.currentTime().seconds
                if now.isFinite { self.position = now }
            }
        }
    }

    /// The player's current time in seconds, read directly from the player.
    var currentSeconds: Double {
        guard let player else { return position }
        let now = player.currentTime().seconds
        return now.isFinite ? now : position
    }

    func togglePlay() {
        guard let player else { return }
        if let shouldPlay = jumpAutoplay {
            jumpAutoplay = !shouldPlay
            if !shouldPlay { Self.activateSound() }
            player.pause()
            return
        }
        if player.timeControlStatus == .paused {
            Self.activateSound()
            player.play()
        } else {
            player.pause()
        }
    }

    func seek(toFraction fraction: Double) {
        let target = MediaPlayback.seekTime(fraction: fraction, duration: duration)
        position = target
        player?.seek(to: CMTime(seconds: target, preferredTimescale: 600), toleranceBefore: .zero, toleranceAfter: .zero)
    }

    /// Sound on with the silent switch on, the way Photos plays a movie.
    private static func activateSound() {
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(.playback, mode: .moviePlayback)
        try? session.setActive(true)
    }

    func stop() {
        jumpGeneration += 1
        jumpAutoplay = nil
        watchdog?.cancel()
        watchdog = nil
        player?.pause()
        if let timeObserver, let player {
            player.removeTimeObserver(timeObserver)
        }
        timeObserver = nil
        statusObservation = nil
        rateObservation = nil
        if let endObserver {
            NotificationCenter.default.removeObserver(endObserver)
        }
        endObserver = nil
        player = nil
        isPlaying = false
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }
}

final class PlayerLayerView: UIView {
    override class var layerClass: AnyClass { AVPlayerLayer.self }
    var playerLayer: AVPlayerLayer { layer as! AVPlayerLayer }
}

struct PlayerSurface: UIViewRepresentable {
    let player: AVPlayer

    func makeUIView(context: Context) -> PlayerLayerView {
        let view = PlayerLayerView()
        view.backgroundColor = .black
        view.playerLayer.videoGravity = .resizeAspect
        view.playerLayer.player = player
        return view
    }

    func updateUIView(_ view: PlayerLayerView, context: Context) {
        if view.playerLayer.player !== player {
            view.playerLayer.player = player
        }
    }
}

struct PhoneVideoView<BottomAccessory: View>: View {
    let source: MediaSource
    var poster: CGImage?
    var chromeVisible = true
    var onToggleChrome: () -> Void = {}
    var onSwipe: (Int) -> Void
    /// The viewer's caption and backup line. It is laid out in the same bottom
    /// stack as the play bar or the failure message, directly above it, so the
    /// two never overlap however tall either one is.
    let bottomAccessory: BottomAccessory
    /// When set, playback starts just before this matched segment.
    var jump: TranscriptJump? = nil
    @StateObject private var controller = VideoController()
    @State private var jumpApplied = false
    @State private var jumpSource: MediaSource? = nil
    @State private var shownPhrase: String? = nil
    @State private var phraseGeneration = 0

    init(
        source: MediaSource,
        poster: CGImage? = nil,
        chromeVisible: Bool = true,
        onToggleChrome: @escaping () -> Void = {},
        onSwipe: @escaping (Int) -> Void,
        jump: TranscriptJump? = nil,
        @ViewBuilder bottomAccessory: () -> BottomAccessory
    ) {
        self.source = source
        self.poster = poster
        self.chromeVisible = chromeVisible
        self.onToggleChrome = onToggleChrome
        self.onSwipe = onSwipe
        self.jump = jump
        self.bottomAccessory = bottomAccessory()
    }

    private func applyJumpIfReady() {
        guard let jump, !jumpApplied, controller.ready, controller.failure == nil else { return }
        jumpApplied = true
        controller.play(from: jump.playbackStart)
        phraseGeneration += 1
        let generation = phraseGeneration
        withAnimation(.easeInOut(duration: 0.2)) { shownPhrase = jump.phrase }
        Task { @MainActor in
            try? await Task.sleep(nanoseconds: 4_000_000_000)
            if phraseGeneration == generation {
                withAnimation(.easeInOut(duration: 0.4)) { shownPhrase = nil }
            }
        }
    }

    var body: some View {
        // The movie fills the whole viewer. The play bar floats over its
        // bottom edge, inside the safe area, instead of sitting below it.
        ZStack {
            ZStack {
                if let player = controller.player {
                    PlayerSurface(player: player)
                } else if let poster {
                    PlatformImage.view(poster)
                        .resizable()
                        .scaledToFit()
                }
                if controller.player == nil || !controller.ready, controller.failure == nil {
                    ProgressView()
                        .tint(.white)
                }
                if chromeVisible, controller.ready, !controller.showsPlaying, controller.failure == nil {
                    // Not a Button: the play bar already has the "Play" button,
                    // and a second one would make UI tests and VoiceOver ambiguous.
                    Image(systemName: "play.circle.fill")
                        .font(.system(size: 64))
                        .foregroundStyle(.white.opacity(0.9))
                        .shadow(radius: 6)
                        .contentShape(Circle())
                        .onTapGesture { controller.togglePlay() }
                        .viewerControl()
                        .accessibilityIdentifier("viewer-play-glyph")
                        .accessibilityHidden(true)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .ignoresSafeArea()
            .simultaneousGesture(
                DragGesture(minimumDistance: 24).onEnded { drag in
                    let step = PageSwipe.step(
                        dx: drag.translation.width,
                        dy: drag.translation.height,
                        allowsPaging: true
                    )
                    if step != 0 { onSwipe(step) }
                }
            )
        }
        // Overlay on the outer stack, which keeps the safe area, so the play
        // bar stays above the home indicator while the movie reaches the edge.
        .overlay(alignment: .bottom) {
            if chromeVisible {
                // One bottom stack: caption and backup line, then the play bar
                // or the failure message under it. The stack sizes itself to
                // its content, so a taller failure message or larger Dynamic
                // Type text pushes the caption up instead of under it.
                VStack(spacing: 6) {
                    bottomAccessory
                    if let failure = controller.failure {
                        Text(failure)
                            .font(.callout)
                            .foregroundStyle(AlbumenTheme.ink)
                            .multilineTextAlignment(.center)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.horizontal, 16)
                            .padding(.bottom, 8)
                    } else {
                        controls
                    }
                }
                .frame(maxWidth: .infinity)
                // A soft scrim behind the whole stack, growing with it, keeps
                // the caption and the controls readable over the movie.
                .background(alignment: .bottom) {
                    LinearGradient(
                        colors: [Color.black.opacity(0), Color.black.opacity(0.6)],
                        startPoint: .top,
                        endPoint: .bottom
                    )
                    .padding(.top, -36)
                    .ignoresSafeArea(edges: .bottom)
                    .allowsHitTesting(false)
                }
                .transition(.opacity)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .animation(.easeInOut(duration: 0.2), value: chromeVisible)
        .overlay(alignment: .top) {
            if let phrase = shownPhrase {
                Text("\u{201C}\(phrase)\u{201D}")
                    .font(.callout.weight(.medium))
                    .foregroundStyle(.white)
                    .lineLimit(2)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(Color.black.opacity(0.62), in: Capsule())
                    .padding(.horizontal, 24)
                    .padding(.top, 72)
                    .transition(.opacity)
                    .allowsHitTesting(false)
                    .accessibilityIdentifier("transcript-match-phrase")
            }
        }
        .task(id: source) {
            if let previousImage = jumpSource, previousImage != source {
                jumpApplied = false
            }
            jumpSource = source
            await controller.load(source)
            applyJumpIfReady()
        }
        .onChange(of: controller.ready) { _, _ in applyJumpIfReady() }
        .onDisappear { controller.stop() }
    }

    private var controls: some View {
        HStack(spacing: 12) {
            Button {
                controller.togglePlay()
            } label: {
                Image(systemName: controller.showsPlaying ? "pause.fill" : "play.fill")
                    .font(.title3)
                    .frame(width: 36, height: 36)
            }
            .buttonStyle(.plain)
            .foregroundStyle(.white)
            .disabled(!controller.ready)
            .accessibilityLabel(controller.showsPlaying ? "Pause" : "Play")
            Text(MediaPlayback.clock(controller.position))
                .font(.caption.monospacedDigit())
                .foregroundStyle(AlbumenTheme.mute)
                .accessibilityIdentifier("video-position")
                .accessibilityValue(String(format: "%.2f", controller.currentSeconds))
            Slider(
                value: Binding(
                    get: { MediaPlayback.fraction(position: controller.position, duration: controller.duration) },
                    set: { controller.seek(toFraction: $0) }
                ),
                in: 0...1,
                onEditingChanged: { editing in controller.scrubbing = editing }
            )
            .disabled(!controller.ready || controller.duration <= 0)
            Text(MediaPlayback.clock(controller.duration))
                .font(.caption.monospacedDigit())
                .foregroundStyle(AlbumenTheme.mute)
        }
        .padding(.horizontal, 16)
        .viewerControl()
    }
}
#endif

#if canImport(SwiftUI)
import SwiftUI

/// The iPhone upload queue: what is backing up, what failed and why, and what is waiting.
/// Rows draw only the preview this device already saved for the grid (R5).
struct UploadQueueScreen: View {
    @ObservedObject var model: LibraryModel
    @ObservedObject var board: BackupBoard
    @Environment(\.dismiss) private var dismiss
    let selectedPhotoDetail: String?

    init(model: LibraryModel, selectedPhotoDetail: String? = nil) {
        self.model = model
        self.board = model.backup
        self.selectedPhotoDetail = selectedPhotoDetail
    }

    private var snapshot: UploadQueueSnapshot {
        UploadQueue.snapshot(
            record: board.phoneBackup,
            photos: UploadQueue.localCatalog(phonePhotos: model.localPhonePhotos, shown: model.photos)
        )
    }

    var body: some View {
        let queue = snapshot
        NavigationStack {
            List {
                Section {
                    header(queue)
                }
                if queue.isEmpty {
                    Section {
                        VStack(alignment: .leading, spacing: 6) {
                            Label("Upload queue is empty", systemImage: "checkmark.circle")
                                .font(.headline)
                                .foregroundStyle(AlbumenTheme.ink)
                                .accessibilityIdentifier("upload-queue-empty")
                            Text(UploadQueue.emptyDetail(queue))
                                .font(.caption)
                                .foregroundStyle(AlbumenTheme.mute)
                        }
                        .padding(.vertical, 6)
                    }
                }
                ForEach(queue.sections, id: \.group) { section in
                    Section {
                        ForEach(section.entries) { entry in
                            UploadQueueRow(entry: entry, thumbs: model.thumbs) {
                                backUpNow()
                            }
                        }
                    } header: {
                        Text("\(section.group.title) (\(section.entries.count))")
                            .accessibilityIdentifier("upload-queue-section-\(section.group.rawValue)")
                    }
                }
            }
            .scrollContentBackground(.hidden)
            .background(AlbumenTheme.canvas)
            .navigationTitle("Upload Queue")
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                Button("Done") { dismiss() }
                    .accessibilityIdentifier("upload-queue-done")
            }
        }
        .desktopMinSize(width: 420, height: 520)
    }

    @ViewBuilder
    private func header(_ queue: UploadQueueSnapshot) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(UploadQueue.headerCounts(queue))
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(AlbumenTheme.ink)
                .accessibilityIdentifier("upload-queue-counts")
            if let selectedPhotoDetail, !selectedPhotoDetail.isEmpty {
                Text(selectedPhotoDetail)
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("upload-queue-photo-detail")
            }
            if let waiting = BackupDestinationWait.queueMessage(problem: queue.problem, notes: (queue.queued + queue.failed).map(\.note)) {
                Label(waiting, systemImage: "clock")
                    .font(.caption)
                    .foregroundStyle(Color(red: 0.95, green: 0.72, blue: 0.32))
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
                    .accessibilityIdentifier("upload-queue-waiting-archive")
            } else if let problem = queue.problem {
                Label("Backup stopped: \(problem)", systemImage: "exclamationmark.triangle")
                    .font(.caption)
                    .foregroundStyle(Color(red: 0.95, green: 0.72, blue: 0.32))
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("upload-queue-problem")
            }
            if !queue.automatic {
                Text("Automatic backup is off.")
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
            }
            #if os(iOS)
            HStack(spacing: 12) {
                if queue.showsBackUpNow {
                    Button("Back up now") { backUpNow() }
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("upload-queue-back-up-now")
                }
                if queue.showsRetryFailed {
                    Button("Retry failed") { backUpNow() }
                        .buttonStyle(.bordered)
                        .accessibilityIdentifier("upload-queue-retry-failed")
                }
            }
            #endif
        }
        .padding(.vertical, 4)
    }

    private func backUpNow() {
        #if os(iOS)
        PhoneBackupRunner.shared.backUpNow()
        #endif
    }
}

/// One row: saved thumbnail, name, capture date and kind, and the failure or waiting note.
struct UploadQueueRow: View {
    let entry: UploadQueueEntry
    @ObservedObject var thumbs: ThumbnailStore
    var retry: () -> Void
    @State private var saved: CGImage?
    @State private var copiedDetails = false

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            thumbnail
                .frame(width: 52, height: 52)
                .clipShape(RoundedRectangle(cornerRadius: 6))
            VStack(alignment: .leading, spacing: 3) {
                Text(entry.title)
                    .foregroundStyle(AlbumenTheme.ink)
                    .lineLimit(1)
                Text(entry.detail)
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .lineLimit(1)
                if let note = entry.note {
                    Text(note)
                        .font(.caption)
                        .foregroundStyle(entry.group == .failed ? Color(red: 0.95, green: 0.55, blue: 0.45) : AlbumenTheme.mute)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                        .accessibilityIdentifier("upload-queue-row-note")
                    if entry.group == .failed {
                        Button {
                            copyDetails()
                            copiedDetails = true
                        } label: {
                            Label(copiedDetails ? "Copied" : "Copy details", systemImage: copiedDetails ? "checkmark" : "doc.on.doc")
                                .font(.caption2)
                        }
                        .buttonStyle(.borderless)
                        .accessibilityIdentifier("upload-queue-copy-details")
                    }
                }
            }
            Spacer(minLength: 4)
            if entry.group == .backingUp {
                ProgressView()
                    .controlSize(.small)
            }
            #if os(iOS)
            if entry.group == .failed {
                Button("Retry", action: retry)
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .accessibilityIdentifier("upload-queue-retry-item")
            }
            #endif
        }
        .padding(.vertical, 2)
        .accessibilityIdentifier("upload-queue-row")
        .contextMenu {
            Button {
                copyDetails()
            } label: {
                Label("Copy details", systemImage: "doc.on.doc")
            }
            .accessibilityIdentifier("upload-queue-copy-details")
        }
        .task(id: UploadQueue.previewLoadKey(for: entry)) {
            saved = await UploadQueuePreview.saved(for: entry)
        }
    }

    private func copyDetails() {
        let text = entry.copyDetails
        #if os(macOS)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        #else
        UIPasteboard.general.string = text
        #endif
    }

    @ViewBuilder
    private var thumbnail: some View {
        if let image = saved ?? entry.photo.flatMap({ thumbs.image(for: $0.id) }) {
            PlatformImage.view(image)
                .resizable()
                .scaledToFill()
        } else {
            ZStack {
                AlbumenTheme.line
                Image(systemName: entry.detail.contains("Video") ? "play.fill" : "photo")
                    .foregroundStyle(AlbumenTheme.mute)
            }
        }
    }
}

/// Reads a preview this device already saved. It never asks Photos or the library
/// computer for one and never opens an original, so the queue cannot build thumbnails.
enum UploadQueuePreview {
    static func saved(for entry: UploadQueueEntry) async -> CGImage? {
        guard let photo = entry.photo else { return nil }
        return await Task.detached(priority: .utility) { () -> CGImage? in
            guard let store = PreviewStore.standard() else { return nil }
            let phoneItem = photo.assetLocalID != nil || photo.id.hasPrefix(PhoneAssetInfo.idPrefix)
            let space = phoneItem ? PreviewStore.phoneSpace : PreviewStore.photoSpace
            guard let data = store.data(space: space, key: photo.id) else { return nil }
            return PreviewImage.decode(data, maxPixel: 256)
        }.value
    }
}
#endif

/// Verification only. When a launch sets ALBUMEN_OPEN_SHEET=upload-queue-sample,
/// the first photos this device lists are shown as backing up, failed, and queued,
/// in memory only, so the Upload Queue screen can be checked with every section.
/// The backup record on disk is not changed.
@MainActor
enum UploadQueueSample {
    static func apply(to model: LibraryModel) {
        let photos = UploadQueue.localCatalog(phonePhotos: model.localPhonePhotos, shown: model.photos)
            .filter { $0.assetLocalID != nil }
        let picks = Array(photos.prefix(7))
        guard !picks.isEmpty else { return }
        var record = model.backup.phoneBackup
        let states: [PhoneBackupItemState] = [
            .backingUp,
            .failed("The library computer could not be reached."),
            .failed("The original could not be read from Photos."),
            .queued(nil),
            .queued("Waiting for Wi-Fi."),
            .queued(nil),
            .backedUp,
        ]
        for (index, photo) in picks.enumerated() {
            record.items[photo.id] = states[index % states.count]
        }
        model.backup.setPhoneBackup(record)
    }
}

#if os(macOS)
/// The Mac thumbnail size, shared by the bottom bar, the shortcuts and both grids.
@MainActor
final class MacThumbnailSize: ObservableObject {
    static let shared = MacThumbnailSize()
    @Published private(set) var size: Double = ThumbnailSize.standard
    private var loaded = false
    /// The library folder on screen, so the size is never written inside it.
    private var libraryPath: String?

    func noteLibrary(_ path: String) {
        libraryPath = path.isEmpty ? nil : path
    }

    func loadIfNeeded() {
        guard !loaded else { return }
        loaded = true
        if let root = try? AlbumenDataFolder.root() {
            size = ThumbnailSize.load(dataRoot: root)
        }
    }

    func set(_ value: Double) {
        loaded = true
        let next = ThumbnailSize.clamp(value)
        guard next != size else { return }
        size = next
        persist()
    }

    func larger() { loadIfNeeded(); set(ThumbnailSize.larger(size)) }
    func smaller() { loadIfNeeded(); set(ThumbnailSize.smaller(size)) }

    private func persist() {
        guard let root = try? AlbumenDataFolder.root() else { return }
        ThumbnailSize.save(size, dataRoot: root, libraryPath: libraryPath)
    }
}

/// The event tile under the pointer and the frame it shows. Only saved
/// thumbnails are read, only for the hovered tile, and only the capped frames.
@MainActor
final class EventSkim: ObservableObject {
    static let shared = EventSkim()
    @Published private(set) var eventID: String?
    @Published private(set) var shownID: String?
    @Published private(set) var frames: [String] = []
    @Published private(set) var images: [String: CGImage] = [:]
    private var generation = 0

    /// The same entry point hover uses. The fraction runs from 0 at the left edge to 1 at the right.
    func skim(eventID: String, photoIDs: [String], fraction: Double) {
        let picked = EventSkimPlan.frames(photoIDs)
        guard !picked.isEmpty else { return }
        if self.eventID != eventID || frames != picked {
            generation += 1
            self.eventID = eventID
            frames = picked
            images = [:]
            loadSaved(picked, generation: generation)
        }
        let index = EventSkimPlan.index(fraction: fraction, count: picked.count)
        if shownID != picked[index] { shownID = picked[index] }
    }

    func end(eventID: String) {
        guard self.eventID == eventID else { return }
        generation += 1
        self.eventID = nil
        shownID = nil
        frames = []
        images = [:]
    }

    /// Reads previews already saved in Albumen's data folder. It never opens an original.
    private func loadSaved(_ ids: [String], generation token: Int) {
        Task { [weak self] in
            let found = await Task.detached(priority: .userInitiated) { () -> [(String, CGImage)] in
                guard let root = try? AlbumenDataFolder.root() else { return [] }
                return ids.compactMap { id in
                    ThumbDiskCache.read(dataRoot: root, id: id).map { (id, $0) }
                }
            }.value
            guard let self, self.generation == token else { return }
            for (id, image) in found { self.images[id] = image }
        }
    }
}

/// Hover on one event tile. Leaving the tile restores its cover.
private struct EventSkimHover: ViewModifier {
    let event: LibraryEvent
    @State private var width: CGFloat = 1

    func body(content: Content) -> some View {
        content
            .background(
                GeometryReader { proxy in
                    Color.clear
                        .onAppear { width = max(proxy.size.width, 1) }
                        .onChange(of: proxy.size.width) { _, w in width = max(w, 1) }
                }
            )
            .onContinuousHover { phase in
                switch phase {
                case .active(let point):
                    EventSkim.shared.skim(
                        eventID: event.id,
                        photoIDs: event.photos.map(\.id),
                        fraction: Double(point.x / width)
                    )
                case .ended:
                    EventSkim.shared.end(eventID: event.id)
                }
            }
            .onDisappear { EventSkim.shared.end(eventID: event.id) }
    }
}

/// The calm bottom bar: a small and a large thumbnail glyph around one slider.
struct MacBrowseBar: View {
    @ObservedObject private var sizes = MacThumbnailSize.shared

    var body: some View {
        HStack(spacing: 8) {
            Button { SlideshowRequest.shared.request() } label: {
                Label("Play Slideshow", systemImage: "play.rectangle")
                    .font(.system(size: 11))
                    .foregroundStyle(AlbumenTheme.mute)
            }
            .buttonStyle(.plain)
            .help("Play a slideshow of the selection, or of everything shown")
            .accessibilityIdentifier("play-slideshow")
            Spacer()
            Image(systemName: "photo")
                .font(.system(size: 9))
                .foregroundStyle(AlbumenTheme.mute)
                .accessibilityHidden(true)
            Slider(
                value: Binding(get: { sizes.size }, set: { sizes.set($0) }),
                in: ThumbnailSize.minimum...ThumbnailSize.maximum
            )
            .controlSize(.mini)
            .frame(width: 140)
            .accessibilityLabel("Thumbnail size")
            .accessibilityIdentifier("thumbnail-size")
            Image(systemName: "photo")
                .font(.system(size: 15))
                .foregroundStyle(AlbumenTheme.mute)
                .accessibilityHidden(true)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 6)
        .background(AlbumenTheme.sidebar)
        .overlay(alignment: .top) {
            Rectangle().fill(AlbumenTheme.line).frame(height: 1)
        }
        .onAppear { sizes.loadIfNeeded() }
    }
}
#endif

#if os(macOS)
struct MacFirstRunView: View {
    @ObservedObject var model: LibraryModel
    @ObservedObject private var access = MacFolderAccess.shared
    let chooseFolder: () -> Void

    var body: some View {
        VStack(spacing: 16) {
            Image(systemName: "photo.on.rectangle.angled")
                .font(.system(size: 48))
                .foregroundStyle(AlbumenTheme.mute)
            Text("Choose your photo folder")
                .font(.title2.weight(.semibold))
                .foregroundStyle(AlbumenTheme.ink)
            Text(access.selectionFailure ?? "Albumen shows the photos and videos in this folder and shares them with your paired devices. It only reads your files.")
                .foregroundStyle(AlbumenTheme.mute)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
            Button("Choose photo folder…", action: chooseFolder)
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .accessibilityIdentifier("first-run-choose-photo-folder")
        }
        .padding(32)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(AlbumenTheme.canvas)
    }
}
#endif

#if os(macOS)
/// A request to start a slideshow, raised by the Play Slideshow button or the View menu.
@MainActor
final class SlideshowRequest: ObservableObject {
    static let shared = SlideshowRequest()
    @Published private(set) var count = 0
    func request() { count += 1 }
}

/// The running slideshow on the Mac. It reads only previews and thumbnails
/// already saved in Albumen's data folder, and never opens an original.
@MainActor
final class MacSlideshow: SlideshowController {
    static let shared = MacSlideshow()

    private var screenWindow: NSWindow?

    override func openPresentation() {
        enterFullScreen()
        installMonitors()
    }

    override func screenPixelSize() -> Int {
        guard let screen = screenWindow?.screen ?? targetScreen() else { return 1920 }
        return max(1, Int(ceil(max(screen.frame.width, screen.frame.height) * screen.backingScaleFactor)))
    }

    override func hideCursor() {
        guard let window = screenWindow, window === presentationWindow else { return }
        presentation.hideCursor(
            { NSCursor.setHiddenUntilMouseMoves(true) },
            restore: { NSCursor.setHiddenUntilMouseMoves(false) }
        )
    }

    private var presentationWindow: NSWindow? {
        presentation.hasWindow ? screenWindow : nil
    }

    private func installMonitors() {
        guard !presentation.hasMonitors else { return }
        if let keys = NSEvent.addLocalMonitorForEvents(matching: .keyDown, handler: { event in
            let code = event.keyCode
            let handled = MainActor.assumeIsolated { () -> Bool in
                let show = MacSlideshow.shared
                guard show.isPresented || show.presentation.isOpen,
                      let key = SlideshowKey.from(keyCode: code) else { return false }
                show.handle(key)
                return true
            }
            return handled ? nil : event
        }) {
            presentation.attachMonitor { NSEvent.removeMonitor(keys) }
        }
        if let mouse = NSEvent.addLocalMonitorForEvents(matching: [.mouseMoved, .leftMouseDown], handler: { event in
            MainActor.assumeIsolated {
                if MacSlideshow.shared.isPresented { MacSlideshow.shared.showControls() }
            }
            return event
        }) {
            presentation.attachMonitor { NSEvent.removeMonitor(mouse) }
        }
        NSApp.windows.first(where: { $0.isVisible && $0.contentView != nil })?.acceptsMouseMovedEvents = true
    }

    /// The screen the library window is on, or the main screen.
    private func targetScreen() -> NSScreen? {
        NSApp.windows.first { $0.isVisible && $0.frame.width > 400 && !($0 is NSPanel) }?.screen ?? NSScreen.main
    }

    /// Covers the whole screen, menu bar included, with its own black window.
    /// A separate window works the same whether or not the library window is
    /// already in full screen, and Esc closes only the slideshow.
    private func enterFullScreen() {
        guard !presentation.hasWindow, let screen = targetScreen() else { return }
        let window = SlideshowWindow(contentRect: screen.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.backgroundColor = .black
        window.level = .screenSaver
        window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary]
        window.acceptsMouseMovedEvents = true
        window.contentView = NSHostingView(rootView: MacSlideshowOverlay())
        window.setFrame(screen.frame, display: true)
        window.makeKeyAndOrderFront(nil)
        screenWindow = window
        presentation.attachWindow { [weak self] in
            window.orderOut(nil)
            window.close()
            if self?.screenWindow === window { self?.screenWindow = nil }
        }
    }
}

/// The slideshow window takes key events, so Space, arrows and Esc reach it.
private final class SlideshowWindow: NSWindow {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { true }
}

/// The full-window slideshow: black backdrop, crossfades, and controls that hide when idle.
struct MacSlideshowOverlay: View {
    @ObservedObject private var show = MacSlideshow.shared

    var body: some View {
        ZStack {
            if show.isPresented || show.presentation.isOpen {
                Color.black.ignoresSafeArea()
                if show.isLoadingPhotos {
                        HStack(spacing: 10) {
                            ProgressView().controlSize(.small)
                            Text("Loading photos for the slideshow…")
                        }
                        .foregroundStyle(.white)
                    }
                if let previousImage = show.previousImage {
                    picture(previousImage).id(ObjectIdentifier(previousImage))
                }
                if let current = show.currentImage {
                    picture(current)
                        .id(ObjectIdentifier(current))
                        .transition(.opacity)
                }
                if show.currentIsVideo {
                    VStack {
                        HStack {
                            Label("Video", systemImage: "video.fill")
                                .font(.caption)
                                .padding(.horizontal, 10)
                                .padding(.vertical, 5)
                                .background(Color.black.opacity(0.55), in: Capsule())
                                .foregroundStyle(.white)
                                .padding(18)
                            Spacer()
                        }
                        Spacer()
                    }
                }
                if show.controlsVisible {
                    controls.transition(.opacity)
                }
            } else if let note = show.note {
                VStack {
                    Spacer()
                    Text(note)
                        .padding(.horizontal, 14)
                        .padding(.vertical, 8)
                        .background(.ultraThinMaterial, in: Capsule())
                        .padding(.bottom, 60)
                }
                .transition(.opacity)
            }
        }
        .animation(.easeInOut(duration: 0.8), value: show.currentImage.map(ObjectIdentifier.init))
        .animation(.easeInOut(duration: 0.3), value: show.controlsVisible)
        .accessibilityIdentifier("slideshow")
    }

    private func picture(_ image: CGImage) -> some View {
        Image(decorative: image, scale: 1)
            .resizable()
            .aspectRatio(contentMode: .fit)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var controls: some View {
        VStack {
            Spacer()
            HStack(spacing: 18) {
                Button { show.previous() } label: { Image(systemName: "backward.fill") }
                    .accessibilityLabel("Previous")
                Button { show.togglePause() } label: {
                    Image(systemName: show.playback.playing ? "pause.fill" : "play.fill")
                }
                .accessibilityLabel(show.playback.playing ? "Pause" : "Play")
                Button { show.next() } label: { Image(systemName: "forward.fill") }
                    .accessibilityLabel("Next")
                Text("\(show.playback.position) of \(show.playback.count)")
                    .monospacedDigit()
                    .desktopMinSize(width: 64)
                HStack(spacing: 6) {
                    Image(systemName: "timer")
                    Slider(
                        value: Binding(get: { show.interval }, set: { show.setInterval($0) }),
                        in: SlideshowTiming.minimum...SlideshowTiming.maximum,
                        step: 0.5
                    )
                    .frame(width: 110)
                    .accessibilityLabel("Seconds per photo")
                    Text(String(format: "%.1f s", show.interval))
                        .monospacedDigit()
                        .frame(width: 44, alignment: .leading)
                }
                Button { show.exit() } label: { Image(systemName: "xmark") }
                    .accessibilityLabel("End Slideshow")
            }
            .buttonStyle(.plain)
            .font(.system(size: 16, weight: .medium))
            .foregroundStyle(.white)
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
            .background(Color.black.opacity(0.6), in: Capsule())
            .overlay(Capsule().stroke(Color.white.opacity(0.15)))
            .padding(.bottom, 36)
        }
    }
}
#endif
