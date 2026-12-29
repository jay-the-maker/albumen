// SPDX-License-Identifier: Apache-2.0

import SwiftUI

/// Cellular backup toggle and manual remote address settings inside Devices & Roles.
/// Kept in its own file to stay isolated from the rest of LibraryViews.swift.
struct RemoteSyncSettingsSection: View {
    @ObservedObject var model: LibraryModel
    @State private var manualHost = ""
    @State private var book = EndpointBook()
    @State private var addressNote: String?
    @State private var showAddresses = false

    var body: some View {
        #if os(iOS)
        VStack(alignment: .leading, spacing: 10) {
            Toggle("Back up over cellular", isOn: Binding(
                get: { model.backup.phoneBackup.allowCellular },
                set: { PhoneBackupRunner.shared.setAllowCellular($0) }
            ))
            .accessibilityIdentifier("cellular-backup")
            Text("Off by default. Also applies to VPNs like Tailscale over cellular.")
                .font(.caption)
                .foregroundStyle(AlbumenTheme.mute)
                .fixedSize(horizontal: false, vertical: true)

            DisclosureGroup("Remote addresses", isExpanded: $showAddresses) {
                VStack(alignment: .leading, spacing: 8) {
                    Text("Albumen remembers your library computer's LAN and VPN addresses automatically. Add a host here if you use a custom address.")
                        .font(.caption)
                        .foregroundStyle(AlbumenTheme.mute)
                        .fixedSize(horizontal: false, vertical: true)

                    HStack(spacing: 8) {
                        TextField("100.64.1.2:47821 or host.ts.net", text: $manualHost)
                            .textFieldStyle(.roundedBorder)
                            .autocorrectionDisabled()
                            .textInputAutocapitalization(.never)
                            .accessibilityIdentifier("remote-address-field")
                        Button("Add") {
                            let input = manualHost
                            Task {
                                let result = await model.addManualEndpoint(input)
                                if result.added != nil {
                                    manualHost = ""
                                    addressNote = "Address saved. Albumen will verify the library identity before connecting."
                                } else {
                                    addressNote = result.error
                                }
                                reloadBook()
                            }
                        }
                        .buttonStyle(.bordered)
                        .disabled(manualHost.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                        .accessibilityIdentifier("remote-address-add")
                    }

                    if let addressNote, !addressNote.isEmpty {
                        Text(addressNote)
                            .font(.caption)
                            .foregroundStyle(AlbumenTheme.mute)
                            .fixedSize(horizontal: false, vertical: true)
                    }

                    if !book.manual.isEmpty {
                        Text("Added by you")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(AlbumenTheme.ink)
                        ForEach(book.manual, id: \.self) { url in
                            HStack {
                                Text(url)
                                    .font(.caption.monospaced())
                                    .foregroundStyle(AlbumenTheme.ink)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                Spacer()
                                Button("Remove") {
                                    model.removeManualEndpoint(url)
                                    reloadBook()
                                }
                                .font(.caption)
                                .buttonStyle(.borderless)
                            }
                        }
                    }

                    if !book.discovered.isEmpty {
                        Text("Remembered automatically")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(AlbumenTheme.ink)
                        ForEach(book.discovered, id: \.self) { url in
                            Text(url)
                                .font(.caption.monospaced())
                                .foregroundStyle(AlbumenTheme.mute)
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                    }
                }
                .padding(.top, 4)
            }
            .accessibilityIdentifier("remote-addresses-disclosure")
        }
        .onAppear { reloadBook() }
        #else
        EmptyView()
        #endif
    }

    private func reloadBook() {
        book = model.currentEndpointBook()
    }
}
