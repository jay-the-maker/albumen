// SPDX-License-Identifier: Apache-2.0

import SwiftUI
#if os(macOS)
import AppKit
#else
import UIKit
#endif

enum AlbumenTheme {
    static let canvas = Color(red: 0, green: 0, blue: 0)
    static let sidebar = Color(red: 0, green: 0, blue: 0)
    static let ink = Color(red: 1, green: 1, blue: 1)
    static let secondary = Color(red: 0.8, green: 0.8, blue: 0.8)
    static let mute = Color(red: 0.533, green: 0.533, blue: 0.533)
    static let line = Color(red: 0.133, green: 0.133, blue: 0.133)
    static let select = Color(red: 0.086, green: 0.086, blue: 0.086)
    static let card = Color(red: 0.047, green: 0.047, blue: 0.047)
    static let cardLine = Color(red: 0.165, green: 0.165, blue: 0.165)
    static let rule = Color(red: 0.267, green: 0.267, blue: 0.267)
}

struct FlatButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.body)
            .foregroundStyle(AlbumenTheme.ink)
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .background(configuration.isPressed ? AlbumenTheme.select : AlbumenTheme.canvas)
            .overlay(Rectangle().stroke(AlbumenTheme.rule, lineWidth: 1))
    }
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

#if os(macOS)
private enum MacPage {
    case library
    case agents
    case diagnostics
}
#endif

struct LibraryScreen: View {
    @ObservedObject var model: LibraryModel
    @Environment(\.horizontalSizeClass) private var sizeClass
    let chooseFolder: () -> Void
    var chooseLibrary: (() -> Void)?
    #if os(macOS)
    @State private var macPage = MacPage.library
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
                HStack(spacing: 0) {
                    compactTab("Events", .events)
                    compactTab("Photos", .photos)
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 10)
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
        VStack(alignment: .leading, spacing: 0) {
            Text("LIBRARY")
                .font(.caption.weight(.medium))
                .tracking(1.4)
                .foregroundStyle(AlbumenTheme.mute)
                .padding(.horizontal, 16)
                .padding(.top, 20)
                .padding(.bottom, 8)
            sectionButton("Events", section: .events)
            #if os(macOS)
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if model.events.isEmpty {
                        Text("No events yet.")
                            .font(.body)
                            .foregroundStyle(AlbumenTheme.mute)
                            .padding(.vertical, 5)
                            .padding(.leading, 28)
                            .padding(.trailing, 16)
                    } else {
                        ForEach(model.events) { event in
                            eventRow(event)
                        }
                    }
                }
            }
            .frame(maxHeight: .infinity)
            #endif
            sectionButton("Photos", section: .photos)
            #if os(macOS)
            macButton("Agents", page: .agents)
            macButton("Diagnostics", page: .diagnostics)
            #endif
            #if !os(macOS)
            Spacer()
            #endif
            VStack(alignment: .leading, spacing: 8) {
                Button("Choose folder", action: chooseFolder)
                    .buttonStyle(FlatButtonStyle())
                if let chooseLibrary {
                    Button("Photos on this iPhone", action: chooseLibrary)
                        .buttonStyle(FlatButtonStyle())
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

    private func sectionButton(_ title: String, section: LibraryModel.Section) -> some View {
        let selected = model.section == section && model.openDay == nil
        return Button {
            model.section = section
            model.openDay = nil
            #if os(macOS)
            macPage = .library
            #endif
        } label: {
            Text(title)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 5)
                .padding(.horizontal, 16)
                .foregroundStyle(selected ? AlbumenTheme.ink : AlbumenTheme.secondary)
                .background(selected ? AlbumenTheme.select : Color.clear)
        }
        .buttonStyle(.plain)
    }

    #if os(macOS)
    private func eventRow(_ event: LibraryEvent) -> some View {
        let selected = model.openDay == event.day
        return Button {
            model.section = .events
            model.openDay = event.day
            macPage = .library
        } label: {
            HStack(spacing: 8) {
                Text(event.title)
                    .lineLimit(1)
                Spacer(minLength: 8)
                Text(event.countLabel)
                    .foregroundStyle(AlbumenTheme.mute)
            }
            .font(.body)
            .padding(.vertical, 5)
            .padding(.leading, 28)
            .padding(.trailing, 16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .foregroundStyle(selected ? AlbumenTheme.ink : AlbumenTheme.secondary)
            .background(selected ? AlbumenTheme.select : Color.clear)
        }
        .buttonStyle(.plain)
    }

    private func macButton(_ title: String, page: MacPage) -> some View {
        Button {
            macPage = page
        } label: {
            Text(title)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 5)
                .padding(.horizontal, 16)
                .foregroundStyle(macPage == page ? AlbumenTheme.ink : AlbumenTheme.secondary)
                .background(macPage == page ? AlbumenTheme.select : Color.clear)
        }
        .buttonStyle(.plain)
    }
    #endif

    private func compactTab(_ title: String, _ section: LibraryModel.Section) -> some View {
        let selected = model.section == section && model.openDay == nil
        return Button {
            model.section = section
            model.openDay = nil
        } label: {
            Text(title)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 6)
                .foregroundStyle(selected ? AlbumenTheme.ink : AlbumenTheme.secondary)
                .background(selected ? AlbumenTheme.select : AlbumenTheme.canvas)
                .overlay(Rectangle().stroke(AlbumenTheme.line, lineWidth: 1))
        }
        .buttonStyle(.plain)
    }

    private var detail: some View {
        #if os(macOS)
        Group {
            switch macPage {
            case .library:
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
        #if os(macOS)
        PhotoGrid(photos: gridPhotos, thumbs: model.thumbs) { photo in
            model.viewer = photo
        }
        #else
        if model.section == .events && model.openDay == nil {
            EventGrid(events: model.events, thumbs: model.thumbs) { event in
                model.openDay = event.day
            }
        } else {
            PhotoGrid(photos: gridPhotos, thumbs: model.thumbs) { photo in
                model.viewer = photo
            }
        }
        #endif
    }

    private var titleBar: some View {
        HStack(spacing: 12) {
            if model.openDay != nil {
                Button("Events") { model.openDay = nil }
                    .buttonStyle(FlatButtonStyle())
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

    private var title: String {
        if let day = model.openDay {
            return day.isEmpty ? "No date" : day
        }
        return model.section == .events ? "Events" : "Photos"
    }
}

struct EventGrid: View {
    let events: [LibraryEvent]
    @ObservedObject var thumbs: ThumbnailStore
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
                LazyVGrid(columns: columns, spacing: 12) {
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
        VStack(alignment: .leading, spacing: 6) {
            tileImage
                .frame(maxWidth: .infinity)
                .frame(height: 148)
                .clipped()
            Text(event.title)
                .font(.body)
                .foregroundStyle(AlbumenTheme.ink)
                .lineLimit(1)
            Text(event.countLabel)
                .font(.caption)
                .foregroundStyle(AlbumenTheme.mute)
        }
        .padding(8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(AlbumenTheme.card)
        .overlay(Rectangle().stroke(AlbumenTheme.cardLine, lineWidth: 1))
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
        .frame(maxWidth: .infinity)
        .frame(height: 148)
        .clipped()
        .background(Color(red: 0.067, green: 0.067, blue: 0.067))
    }
}

struct PhotoGrid: View {
    let photos: [LibraryPhoto]
    @ObservedObject var thumbs: ThumbnailStore
    let open: (LibraryPhoto) -> Void

    private let columns = [GridItem(.adaptive(minimum: 160, maximum: 220), spacing: 12)]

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
        VStack(alignment: .leading, spacing: 6) {
            Group {
                if let image = thumbs.image(for: photo.id) {
                    PlatformImage.view(image)
                        .resizable()
                        .scaledToFill()
                } else {
                    Color(red: 0.067, green: 0.067, blue: 0.067)
                }
            }
            .frame(maxWidth: .infinity)
            .frame(height: 148)
            .clipped()
            Text(photo.stamp)
                .font(.caption)
                .foregroundStyle(AlbumenTheme.mute)
                .lineLimit(1)
        }
        .padding(8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(AlbumenTheme.card)
        .overlay(Rectangle().stroke(AlbumenTheme.cardLine, lineWidth: 1))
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
                        .buttonStyle(FlatButtonStyle())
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
                        .background(AlbumenTheme.card)
                        .overlay(Rectangle().stroke(AlbumenTheme.cardLine, lineWidth: 1))
                }
            }
            .padding(20)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(AlbumenTheme.canvas)
    }
}

struct DiagnosticsPanel: View {
    @ObservedObject private var config = AgentConfig.shared
    @State private var report = "Open this page to read the local log."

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
                Text(report)
                    .font(.system(.body, design: .monospaced))
                    .textSelection(.enabled)
                    .foregroundStyle(AlbumenTheme.ink)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Button("Save report…") { save(redact: false) }
                    .buttonStyle(FlatButtonStyle())
                Button("Save report with paths redacted…") { save(redact: true) }
                    .buttonStyle(FlatButtonStyle())
            }
            .padding(20)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(AlbumenTheme.canvas)
        .task { report = load(redact: false) }
    }

    private func load(redact: Bool) -> String {
        guard let data = try? AlbumenDataFolder.root() else { return "The data folder is unavailable." }
        let status = data.appendingPathComponent("diagnostics/status.json")
        let log = data.appendingPathComponent("diagnostics/activity.jsonl")
        var text = (try? String(contentsOf: status, encoding: .utf8)) ?? "No job yet.\n"
        if let lines = try? String(contentsOf: log, encoding: .utf8) {
            text += "\n" + lines
        }
        if redact {
            text = text.replacingOccurrences(of: data.path, with: "<data>")
        }
        return text
    }

    private func save(redact: Bool) {
        let panel = NSSavePanel()
        panel.canCreateDirectories = true
        panel.nameFieldStringValue = "albumen-diagnostics.json"
        panel.prompt = "Save"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        try? load(redact: redact).data(using: .utf8)?.write(to: url)
    }
}
#endif
