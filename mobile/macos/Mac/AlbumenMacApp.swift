// SPDX-License-Identifier: Apache-2.0

import AppKit
import SwiftUI

@main
struct AlbumenMacApp: App {
    @StateObject private var model = LibraryModel()

    var body: some Scene {
        WindowGroup {
            LibraryScreen(model: model, chooseFolder: chooseFolder, chooseLibrary: nil)
                .frame(minWidth: 960, minHeight: 640)
                .task { await model.restoreFolder() }
        }
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("Choose Folder…") { chooseFolder() }
                    .keyboardShortcut("o", modifiers: [.command])
            }
        }
    }

    private func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = false
        panel.prompt = "Choose"
        panel.message = "Albumen only reads this folder."
        guard panel.runModal() == .OK, let url = panel.url else { return }
        Task { await model.openFolder(url) }
    }
}
