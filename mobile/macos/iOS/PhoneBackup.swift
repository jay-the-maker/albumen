// SPDX-License-Identifier: Apache-2.0

import CryptoKit
import Foundation
import Photos

/// Sends original Photos bytes to the paired Mac, one at a time.
@MainActor
enum PhoneBackup {
    static func start(base: String, token: String, report: @escaping (String) -> Void) async {
        let assets = fetchAssets()
        var files: [(filename: String, sha: String, url: URL)] = []
        let scratch = FileManager.default.temporaryDirectory.appendingPathComponent("albumen-backup", isDirectory: true)
        try? FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
        for asset in assets {
            let exported = await export(asset, scratch: scratch)
            files.append(contentsOf: exported)
        }
        let known = await check(base: base, token: token, hashes: files.map(\.sha))
        let waiting = files.filter { !known.contains($0.sha.lowercased()) }
        let total = waiting.count
        var done = 0
        report(total == 0 ? "Backed up (\(files.count) items)" : "Backing up 0 of \(total)…")
        for item in waiting {
            if let server = await upload(base: base, token: token, filename: item.filename, sha: item.sha, file: item.url),
               server.lowercased() == item.sha.lowercased() {
                done += 1
                report("Backing up \(done) of \(total)…")
            }
            try? FileManager.default.removeItem(at: item.url)
        }
        report("Backed up (\(done + (files.count - total)) items)")
    }

    private static func fetchAssets() -> [PHAsset] {
        var found: [PHAsset] = []
        PHAsset.fetchAssets(with: PHFetchOptions()).enumerateObjects { asset, _, _ in
            found.append(asset)
        }
        return found
    }

    private static func export(_ asset: PHAsset, scratch: URL) async -> [(filename: String, sha: String, url: URL)] {
        let resources = PHAssetResource.assetResources(for: asset)
        let still = resources.first { $0.type == .photo || $0.type == .fullSizePhoto || $0.type == .video || $0.type == .fullSizeVideo }
        guard let still else { return [] }
        var items: [(PHAssetResource, String)] = [(still, still.originalFilename)]
        if let adjustment = resources.first(where: { $0.type == .adjustmentData }) {
            let name = still.originalFilename.lowercased().hasSuffix(".aae")
                ? still.originalFilename
                : still.originalFilename + ".AAE"
            items.append((adjustment, name))
        }
        var exported: [(filename: String, sha: String, url: URL)] = []
        for (resource, filename) in items {
            let url = scratch.appendingPathComponent(UUID().uuidString, isDirectory: false)
            let options = PHAssetResourceRequestOptions()
            options.isNetworkAccessAllowed = true
            let wrote: Bool = await withCheckedContinuation { continuation in
                PHAssetResourceManager.default().writeData(for: resource, toFile: url, options: options) { error in
                    continuation.resume(returning: error == nil)
                }
            }
            guard wrote, let sha = sha256(url) else {
                try? FileManager.default.removeItem(at: url)
                continue
            }
            exported.append((filename, sha, url))
        }
        return exported
    }

    private static func check(base: String, token: String, hashes: [String]) async -> Set<String> {
        guard let url = endpoint(base, "/v1/originals/check") else { return [] }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try? JSONSerialization.data(withJSONObject: ["sha256": hashes])
        guard let (data, response) = try? await URLSession.shared.data(for: request),
              let http = response as? HTTPURLResponse, http.statusCode == 200,
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rows = object["present"] as? [String]
        else { return [] }
        return Set(rows.map { $0.lowercased() })
    }

    private static func upload(base: String, token: String, filename: String, sha: String, file: URL) async -> String? {
        guard let url = endpoint(base, "/v1/originals") else { return nil }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue(sha, forHTTPHeaderField: "X-Albumen-Sha256")
        request.setValue(filename, forHTTPHeaderField: "X-Albumen-Filename")
        guard let (data, response) = try? await URLSession.shared.upload(for: request, fromFile: file),
              let http = response as? HTTPURLResponse,
              http.statusCode == 200 || http.statusCode == 201,
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }
        return object["sha256"] as? String
    }

    private static func endpoint(_ base: String, _ path: String) -> URL? {
        var root = base.trimmingCharacters(in: .whitespacesAndNewlines)
        while root.hasSuffix("/") { root.removeLast() }
        return URL(string: root + path)
    }

    private static func sha256(_ url: URL) -> String? {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return nil }
        defer { try? handle.close() }
        var hasher = SHA256()
        while true {
            let chunk = (try? handle.read(upToCount: 1024 * 1024)) ?? Data()
            if chunk.isEmpty { break }
            hasher.update(data: chunk)
        }
        return hasher.finalize().map { String(format: "%02x", $0) }.joined()
    }
}
