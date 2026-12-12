// SPDX-License-Identifier: Apache-2.0

import SwiftUI
#if os(macOS)
import AppKit
#else
import UIKit
#endif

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
    #if os(macOS)
    @State private var sidebarSelection = SidebarSelection()
    #endif

    private var gridPhotos: [LibraryPhoto] {
        if let day = model.openDay {
            return model.photos(on: day)
        }
        return model.photos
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
        .overlay {
            if model.viewer != nil {
                PhotoViewer(model: model)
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

    private var compactBody: some View {
        NavigationStack {
            VStack(spacing: 0) {
                Picker("Show", selection: $model.section) {
                    Text("Events").tag(LibraryModel.Section.events)
                    Text("Photos").tag(LibraryModel.Section.photos)
                }
                .pickerStyle(.segmented)
                .padding(.horizontal, 16)
                .padding(.vertical, 10)
                .onChange(of: model.section) { _, _ in
                    model.openDay = nil
                }
                grid
            }
            .background(AlbumenTheme.canvas)
            .navigationTitle(title)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    if model.openDay != nil {
                        Button("Events") { model.openDay = nil }
                    }
                }
                ToolbarItem(placement: .primaryAction) {
                    Menu("Library") {
                        Button("Choose folder", action: chooseFolder)
                        if let chooseLibrary {
                            Button("Photos on this iPhone", action: chooseLibrary)
                        }
                    }
                }
            }
            .safeAreaInset(edge: .bottom) {
                Text(model.status)
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 16)
                    .padding(.vertical, 8)
                    .background(AlbumenTheme.sidebar)
            }
        }
    }

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("LIBRARY")
                .font(.caption.weight(.semibold))
                .foregroundStyle(AlbumenTheme.mute)
                .padding(.horizontal, 16)
                .padding(.top, 16)
            sectionButton("Events", system: "rectangle.stack", section: .events)
            sectionButton("Photos", system: "photo.on.rectangle", section: .photos)
            #if os(macOS)
            macButton("Agents", system: "terminal", item: .agents)
            macButton("Diagnostics", system: "waveform.path.ecg", item: .diagnostics)
            #endif
            Spacer()
            VStack(alignment: .leading, spacing: 8) {
                Button("Choose folder", action: chooseFolder)
                    .buttonStyle(.bordered)
                #if os(macOS)
                Button("Rescan") { Task { await model.rescan() } }
                    .buttonStyle(.bordered)
                    .disabled(model.sourceLabel.isEmpty || model.busy)
                #endif
                if let chooseLibrary {
                    Button("Photos on this iPhone", action: chooseLibrary)
                        .buttonStyle(.bordered)
                }
                Text(model.status)
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .fixedSize(horizontal: false, vertical: true)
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
        }
        .frame(minWidth: 200, idealWidth: 230, maxWidth: 260)
        .background(AlbumenTheme.sidebar)
    }

    private func sectionIsOn(_ section: LibraryModel.Section) -> Bool {
        #if os(macOS)
        let item: SidebarItem = section == .events ? .events : .photos
        return sidebarSelection.isHighlighted(item)
        #else
        return model.section == section && model.openDay == nil
        #endif
    }

    private func sectionButton(_ title: String, system: String, section: LibraryModel.Section) -> some View {
        let on = sectionIsOn(section)
        return Button {
            model.section = section
            model.openDay = nil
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

    #if os(macOS)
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

    private var detail: some View {
        #if os(macOS)
        Group {
            switch sidebarSelection.item {
            case .events, .photos:
                VStack(alignment: .leading, spacing: 0) {
                    titleBar
                    grid
                }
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
            EventGrid(events: model.events, thumbs: model.thumbs) { event in
                model.openDay = event.day
            }
        } else {
            PhotoGrid(photos: gridPhotos, thumbs: model.thumbs) { photo in
                model.viewer = photo
            }
        }
    }

    private var titleBar: some View {
        HStack(spacing: 12) {
            if model.openDay != nil {
                Button("Events") { model.openDay = nil }
                    .buttonStyle(.bordered)
            }
            Text(title)
                .font(.headline)
                .foregroundStyle(AlbumenTheme.ink)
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
        #if os(macOS)
        return sidebarSelection.item == .events && model.openDay == nil
        #else
        return model.section == .events && model.openDay == nil
        #endif
    }

    private var title: String {
        if let day = model.openDay {
            return day.isEmpty ? "No date" : day
        }
        #if os(macOS)
        return sidebarSelection.item == .photos ? "Photos" : "Events"
        #else
        return model.section == .events ? "Events" : "Photos"
        #endif
    }
}

struct EventGrid: View {
    let events: [LibraryEvent]
    /// Passed through to each tile. The grid itself does not watch thumbnail
    /// updates, so a new preview does not diff the whole library.
    let thumbs: ThumbnailStore
    let open: (LibraryEvent) -> Void

    private let columns = [GridItem(.adaptive(minimum: 180, maximum: 240), spacing: 16)]

    var body: some View {
        ScrollView {
            if events.isEmpty {
                Text("No events yet.")
                    .foregroundStyle(AlbumenTheme.mute)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(24)
            } else {
                LazyVGrid(columns: columns, spacing: 22) {
                    ForEach(events) { event in
                        Button { open(event) } label: {
                            EventTile(event: event, thumbs: thumbs)
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(20)
            }
        }
        .background(AlbumenTheme.canvas)
    }
}

struct EventTile: View {
    let event: LibraryEvent
    @ObservedObject var thumbs: ThumbnailStore

    var body: some View {
        VStack(spacing: 8) {
            ZStack {
                tileImage
                    .offset(x: 8, y: -8)
                    .opacity(0.55)
                tileImage
            }
            .frame(height: 140)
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

    private var tileImage: some View {
        Group {
            if let id = event.photos.first?.id, let image = thumbs.image(for: id) {
                PlatformImage.view(image)
                    .resizable()
                    .scaledToFill()
            } else {
                AlbumenTheme.line
            }
        }
        .frame(width: 168, height: 126)
        .clipShape(RoundedRectangle(cornerRadius: 4))
    }
}

struct PhotoGrid: View {
    let photos: [LibraryPhoto]
    /// Passed through to each tile. The grid itself does not watch thumbnail
    /// updates, so a new preview does not diff the whole library.
    let thumbs: ThumbnailStore
    let open: (LibraryPhoto) -> Void

    private let columns = [GridItem(.adaptive(minimum: 150, maximum: 220), spacing: 14)]

    var body: some View {
        ScrollView {
            if photos.isEmpty {
                Text("No photos to show.")
                    .foregroundStyle(AlbumenTheme.mute)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(24)
            } else {
                LazyVGrid(columns: columns, spacing: 16) {
                    ForEach(photos) { photo in
                        Button { open(photo) } label: {
                            PhotoTile(photo: photo, thumbs: thumbs)
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(20)
            }
        }
        .background(AlbumenTheme.canvas)
    }
}

struct PhotoTile: View {
    let photo: LibraryPhoto
    @ObservedObject var thumbs: ThumbnailStore

    var body: some View {
        VStack(spacing: 6) {
            Group {
                if let image = thumbs.image(for: photo.id) {
                    PlatformImage.view(image)
                        .resizable()
                        .scaledToFill()
                } else {
                    AlbumenTheme.line
                }
            }
            .frame(height: 120)
            .frame(maxWidth: .infinity)
            .clipShape(RoundedRectangle(cornerRadius: 4))
            Text(photo.stamp)
                .font(.caption)
                .foregroundStyle(AlbumenTheme.mute)
                .lineLimit(1)
        }
        .task(id: photo.id) {
            await thumbs.loadThumb(photo)
        }
    }
}

struct PhotoViewer: View {
    @ObservedObject var model: LibraryModel
    @State private var full: CGImage?

    private var list: [LibraryPhoto] { model.viewerList }

    private var index: Int {
        guard let current = model.viewer else { return 0 }
        return list.firstIndex(of: current) ?? 0
    }

    var body: some View {
        ZStack {
            Color.black.opacity(0.96).ignoresSafeArea()
            VStack(spacing: 12) {
                HStack {
                    Spacer()
                    Button("Close") { model.viewer = nil }
                        .keyboardShortcut(.escape, modifiers: [])
                        .buttonStyle(.bordered)
                }
                Spacer()
                if let full {
                    PlatformImage.view(full)
                        .resizable()
                        .scaledToFit()
                        .padding(.horizontal, 48)
                } else if let current = model.viewer, let thumb = model.thumbs.image(for: current.id) {
                    PlatformImage.view(thumb)
                        .resizable()
                        .scaledToFit()
                        .padding(.horizontal, 48)
                } else {
                    ProgressView()
                }
                Spacer()
                if let current = model.viewer {
                    Text("\(current.name)  ·  \(current.stamp)  ·  \(index + 1) of \(max(list.count, 1))")
                        .font(.callout)
                        .foregroundStyle(AlbumenTheme.ink)
                }
            }
            .padding(16)
            HStack {
                Button { step(-1) } label: {
                    Image(systemName: "chevron.left")
                        .font(.title)
                        .padding()
                }
                .buttonStyle(.plain)
                .keyboardShortcut(.leftArrow, modifiers: [])
                Spacer()
                Button { step(1) } label: {
                    Image(systemName: "chevron.right")
                        .font(.title)
                        .padding()
                }
                .buttonStyle(.plain)
                .keyboardShortcut(.rightArrow, modifiers: [])
            }
            .foregroundStyle(.white)
            .padding(.horizontal, 8)
        }
        .task(id: model.viewer?.id) {
            guard let current = model.viewer else { return }
            full = await model.thumbs.fullImage(current)
        }
    }

    private func step(_ delta: Int) {
        guard !list.isEmpty else { return }
        let next = (index + delta + list.count) % list.count
        model.viewer = list[next]
        full = nil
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
#endif
