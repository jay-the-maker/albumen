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
    @Environment(\.horizontalSizeClass) private var sizeClass
    let chooseFolder: () -> Void
    var chooseLibrary: (() -> Void)?
    var openMac: (() -> Void)? = nil
    var reconnectMac: (() -> Void)? = nil
    var connectMac: (() -> Void)? = nil
    var unpairMac: (() -> Void)? = nil
    #if os(macOS)
    @State private var sidebarSelection = SidebarSelection()
    @State private var showSettings = false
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
    @State private var showPhoneSettings = false

    private var filterQuery: LibrarySearch.Query {
        LibrarySearch.Query(text: model.searchText, favoritesOnly: model.favoritesOnly)
    }

    private var gridPhotos: [LibraryPhoto] {
        if let status = model.backupFilter {
            return model.photos(withStatus: status)
        }
        let base: [LibraryPhoto]
        if filterQuery.isActive {
            base = shownPhotos
        } else if let day = model.openDay {
            base = model.photos(on: day)
        } else {
            base = model.photos
        }
        if let focus = model.peopleFilter {
            return base.filter { focus.members.contains($0.id) }
        }
        if let ids = model.placeIDs {
            return base.filter { ids.contains($0.id) }
        }
        if let mediaSlug {
            // Filtered on a background task. The grid never walks the library.
            guard let shown = mediaShown, shown.slug == mediaSlug else { return [] }
            return shown.photos
        }
        if collectionQuery.isActive {
            return shownPhotos
        }
        return base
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
        .sheet(isPresented: $model.showConnectionDetail) {
            ConnectionDetailSheet(model: model, connectMac: connectMac)
        }
        .sheet(isPresented: $showPhoneSettings) {
            ConnectionDetailSheet(model: model, connectMac: connectMac)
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
                VStack(alignment: .leading, spacing: 0) {
                    titleBar
                    grid
                }
            case .places:
                placesScreen
            case .people:
                PeopleScreen(model: model)
            case .pair:
                PairingPanel()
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
                    }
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
        let base: [LibraryPhoto]
        if filterQuery.isActive {
            base = shownPhotos
        } else if let day = model.openDay {
            base = model.photos(on: day)
        } else {
            base = model.photos
        }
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
            var photos = LibrarySearch.photos(photos, marks: marks, query: query, albums: albums, transcripts: transcripts)
            let events = LibrarySearch.events(events, marks: marks, query: query, albums: albums, transcripts: transcripts)
            if collection.flaggedOnly {
                photos = photos.filter { marks[$0.id]?.flagged == true }
            }
            if !collection.albumMembers.isEmpty || collection.albumFilter {
                let match = AlbumMatch(members: collection.albumMembers)
                photos = photos.filter { match.contains(id: $0.id, name: $0.name) }
            }
            if collection.smartFilter {
                let ids = Set(collection.smartIDs)
                photos = photos.filter { ids.contains($0.id) }
            }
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

/// The photos for one media-type chip, filtered off t
… 109893 bytes dropped …
enTheme.ink)
                        .textSelection(.enabled)
                    Text("Read only")
                        .font(.caption.weight(.semibold))
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                        .background(AlbumenTheme.select.opacity(0.45), in: Capsule())
                        .foregroundStyle(AlbumenTheme.ink)
                    Text("Albumen keeps its own files in its data folder.")
                        .foregroundStyle(AlbumenTheme.mute)
                    LanStayAvailableToggle()
                    HStack {
                        Button("Choose folder…", action: chooseFolder)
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
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = "Open"
        panel.message = message
        guard panel.runModal() == .OK, let url = panel.url else { return nil }
        return DirectoryChoice.normalize(url.path)
    }
}
#endif

/// How the phone backup is going, including a visible reason when it cannot run.
/// On iPhone the summary row opens the Upload Queue screen, also when nothing is waiting.
struct PhoneBackupSummary: View {
    @ObservedObject var board: BackupBoard
    var model: LibraryModel? = nil
    @State private var showQueue = false

    var body: some View {
        let record = board.phoneBackup
        let states = Array(record.items.values)
        let queued = states.filter { if case .queued = $0 { return true } else { return false } }.count
        let sending = states.filter { $0 == .backingUp }.count
        let failed = states.filter { if case .failed = $0 { return true } else { return false } }.count
        VStack(alignment: .leading, spacing: 4) {
            if let problem = record.problem, !problem.isEmpty {
                Label("Backup stopped: \(problem)", systemImage: "exclamationmark.triangle")
                    .foregroundStyle(Color(red: 0.95, green: 0.72, blue: 0.32))
                    .accessibilityIdentifier("backup-problem")
            }
            #if os(iOS)
            if let model {
                Button {
                    showQueue = true
                } label: {
                    HStack(spacing: 6) {
                        Text(UploadQueue.summaryRowText(record: record))
                            .foregroundStyle(AlbumenTheme.mute)
                        Spacer(minLength: 8)
                        Image(systemName: "chevron.right")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(AlbumenTheme.mute)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("backup-progress")
                .accessibilityHint("Opens the upload queue")
                .sheet(isPresented: $showQueue) {
                    UploadQueueScreen(model: model)
                }
                .onAppear {
                    // Verification only: open the queue when a launch asks for it.
                    if ProcessInfo.processInfo.environment["ALBUMEN_OPEN_SHEET"] == "upload-queue" {
                        showQueue = true
                    }
                }
            } else if queued + sending + failed > 0 {
                Text("Queued \(queued) · Backing up \(sending) · Failed \(failed)")
                    .foregroundStyle(AlbumenTheme.mute)
                    .accessibilityIdentifier("backup-progress")
            }
            #else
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

    var body: some View {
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
                    title: "Archive directory",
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
                guard let path = MacFolderPanel.choose(message: "Originals are saved here in year and day folders.") else { return }
                host.archiveDirectory = path
                directoryError = nil
                Task { await save(host) }
            }
        }
        #endif
        return nil
    }

    private func sourceChooser(local: Bool, type: String) -> (() -> Void)? {
        #if os(macOS)
        if local && model.pairedDevice == nil && type == "mac" {
            return {
                guard let path = MacFolderPanel.choose(message: "New photos and videos come from this folder.") else { return }
                host.sourceDirectory = path
                directoryError = nil
                Task { await save(host) }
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
            applyDirectory(answer)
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

    func togglePlay() {
        guard let player else { return }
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
    @StateObject private var controller = VideoController()

    init(
        source: MediaSource,
        poster: CGImage? = nil,
        chromeVisible: Bool = true,
        onToggleChrome: @escaping () -> Void = {},
        onSwipe: @escaping (Int) -> Void,
        @ViewBuilder bottomAccessory: () -> BottomAccessory
    ) {
        self.source = source
        self.poster = poster
        self.chromeVisible = chromeVisible
        self.onToggleChrome = onToggleChrome
        self.onSwipe = onSwipe
        self.bottomAccessory = bottomAccessory()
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
                if chromeVisible, controller.ready, !controller.isPlaying, controller.failure == nil {
                    // Not a Button: the play bar already has the "Play" button,
                    // and a second one would make UI tests and VoiceOver ambiguous.
                    Image(systemName: "play.circle.fill")
                        .font(.system(size: 64))
                        .foregroundStyle(.white.opacity(0.9))
                        .shadow(radius: 6)
                        .contentShape(Circle())
                        .onTapGesture { controller.togglePlay() }
                        .accessibilityHidden(true)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .ignoresSafeArea()
            .contentShape(Rectangle())
            .onTapGesture { onToggleChrome() }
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
        .task(id: source) { await controller.load(source) }
        .onDisappear { controller.stop() }
    }

    private var controls: some View {
        HStack(spacing: 12) {
            Button {
                controller.togglePlay()
            } label: {
                Image(systemName: controller.isPlaying ? "pause.fill" : "play.fill")
                    .font(.title3)
                    .frame(width: 36, height: 36)
            }
            .buttonStyle(.plain)
            .foregroundStyle(.white)
            .disabled(!controller.ready)
            .accessibilityLabel(controller.isPlaying ? "Pause" : "Play")
            Text(MediaPlayback.clock(controller.position))
                .font(.caption.monospacedDigit())
                .foregroundStyle(AlbumenTheme.mute)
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

    init(model: LibraryModel) {
        self.model = model
        self.board = model.backup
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
            if let problem = queue.problem {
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
        .task(id: UploadQueue.previewLoadKey(for: entry)) {
            saved = await UploadQueuePreview.saved(for: entry)
        }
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
