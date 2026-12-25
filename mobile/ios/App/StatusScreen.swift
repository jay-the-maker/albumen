// SPDX-License-Identifier: Apache-2.0

import Photos
import SwiftUI
import UIKit
import UserNotifications

import AlbumenBackup
import AlbumenUpload

struct StatusScreen: View {
    @State private var endpoint = ""
    @State private var user = ""
    @State private var password = ""
    @State private var status = BackupReport().text
    @State private var roles = DeviceRoles.pairedPhone
    @State private var backup = SourceBackupController()
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text("Albumen")
                    .font(.title)
                Text("Copies originals to your receiver. Photos stay in the library.")
                roleRow(DeviceRoles.archiveTitle, DeviceRoles.archiveDetail, archiveBinding)
                roleRow(DeviceRoles.sourceTitle, DeviceRoles.sourceDetail, sourceBinding)
                roleRow(DeviceRoles.viewerTitle, DeviceRoles.viewerDetail, viewerBinding)
                if let line = backup.configure(
                    source: roles.source,
                    archive: true,
                    macName: "your library computer",
                    archiveDirectory: endpoint.isEmpty ? nil : endpoint
                ) {
                    Text("Backup").font(.headline)
                    Text(line)
                    if case .needsArchive = backup.phase {
                        EmptyView()
                    } else {
                        Button("Back up now") {
                            Task { await backUpNow() }
                        }
                        .buttonStyle(.bordered)
                        Toggle("Automatic backup on Wi-Fi", isOn: $backup.automaticOnWifi)
                    }
                }
                if roles.source {
                TextField("Receiver", text: $endpoint)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                TextField("User", text: $user)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                SecureField("Receiver password", text: $password)
                Button("Save and back up") {
                    saveAndBackup()
                }
                Text(status)
                    .font(.body.monospaced())
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .padding()
        }
        .onAppear(perform: reload)
        .onChange(of: scenePhase) { phase in
            if phase == .active {
                reload()
            }
        }
    }

    private func roleRow(_ title: String, _ detail: String, _ isOn: Binding<Bool>) -> some View {
        HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                Text(detail).font(.caption)
            }
            Spacer(minLength: 12)
            Toggle("", isOn: isOn)
                .labelsHidden()
                .toggleStyle(.switch)
        }
    }

    private var archiveBinding: Binding<Bool> {
        binding(\.archive)
    }

    private var sourceBinding: Binding<Bool> {
        binding(\.source)
    }

    private var viewerBinding: Binding<Bool> {
        binding(\.viewer)
    }

    private func binding(_ key: WritableKeyPath<DeviceRoles, Bool>) -> Binding<Bool> {
        Binding(
            get: { roles[keyPath: key] },
            set: { value in
                roles[keyPath: key] = value
                try? DeviceRoleStore.save(roles, directory: BackupContainer.directory())
            }
        )
    }

    private func backUpNow() async {
        let directory = endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !directory.isEmpty else {
            _ = backup.configure(source: roles.source, archive: true, macName: "your library computer", archiveDirectory: nil)
            return
        }
        let scratch = BackupContainer.directory().appendingPathComponent("backup-scratch", isDirectory: true)
        let assets = SourceLibrary.assets()
        var files: [BackupFile] = []
        var locations: [String: URL] = [:]
        for asset in assets {
            let exported = (try? await SourceLibrary.export(asset, scratch: scratch)) ?? []
            for item in exported {
                files.append(item.file)
                locations[item.file.sha256.lowercased()] = item.url
            }
        }
        let waiting = backup.begin(files)
        for item in waiting {
            guard let url = locations[item.sha256.lowercased()] else { continue }
            if let server = await upload(item, file: url) {
                _ = backup.confirm(localSha: item.sha256, serverSha: server)
            }
            CameraRollBackup.removeScratchFile(url, scratch: scratch)
        }
        backup.finish()
        status = backup.statusLine
    }

    private func upload(_ item: BackupFile, file: URL) async -> String? {
        guard let url = URL(string: endpoint.trimmingCharacters(in: .whitespacesAndNewlines) + "/v1/originals") else {
            return nil
        }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.setValue(item.sha256, forHTTPHeaderField: "X-Albumen-Sha256")
        request.setValue(item.filename, forHTTPHeaderField: "X-Albumen-Filename")
        guard let (data, response) = try? await URLSession.shared.upload(for: request, fromFile: file),
              let http = response as? HTTPURLResponse,
              http.statusCode == 200 || http.statusCode == 201,
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let sha = object["sha256"] as? String
        else { return nil }
        return sha
    }

    private func reload() {
        let directory = BackupContainer.directory()
        roles = DeviceRoleStore.load(directory: directory, fallback: .pairedPhone)
        status = BackupReportStore.readStatus(directory: directory)
        if let config = try? ReceiverEndpointStore.load(directory: directory) {
            if endpoint.isEmpty {
                endpoint = config.endpoint
            }
            if user.isEmpty {
                user = config.user
            }
        }
    }

    private func saveAndBackup() {
        let directory = BackupContainer.directory()
        do {
            try ReceiverEndpointStore.save(
                ReceiverEndpoint(endpoint: endpoint, user: user),
                directory: directory
            )
            if !password.isEmpty {
                try ReceiverPassword.save(password, accessGroup: KeychainAccess.group(bundle: .main))
                password = ""
            }
        } catch {
            status = "The receiver settings were not saved: \(error)\n\(BackupReport().text)"
            FailureNotice.post(status)
            return
        }
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { _, _ in }
        PHPhotoLibrary.requestAuthorization(for: .readWrite) { _ in
            Task { @MainActor in
                status = await PhotoLibraryBackup.run(
                    directory: directory,
                    accessGroup: KeychainAccess.group(bundle: .main),
                    includeExisting: true
                )
                if !status.hasSuffix("Failures 0.") {
                    FailureNotice.post(status)
                }
                (UIApplication.shared.delegate as? AppDelegate)?.observer.start()
                (UIApplication.shared.delegate as? AppDelegate)?.scheduleRefresh()
            }
        }
    }
}
