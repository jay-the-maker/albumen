// SPDX-License-Identifier: Apache-2.0

import Foundation
@preconcurrency import Photos

import AlbumenUpload

/// Original bytes from the Photos library, including an adjustment sidecar when one is present.
public enum SourceLibrary {
    public struct Exported: Sendable {
        public var file: BackupFile
        public var url: URL
    }

    public static func assets() -> [PHAsset] {
        var found: [PHAsset] = []
        PHAsset.fetchAssets(with: PHFetchOptions()).enumerateObjects { asset, _, _ in
            found.append(asset)
        }
        return found
    }

    /// Write each original into `scratch`. The Photos item stays in the library.
    public static func export(_ asset: PHAsset, scratch: URL) async throws -> [Exported] {
        try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
        let items = try OriginalResources.forAsset(asset)
        var exported: [Exported] = []
        let stillName = items.first?.uploadFilename ?? "photo"
        for item in items {
            let adjustment = item.resource.type == .adjustmentData
            let filename = adjustment
                ? BackupFile.adjustmentName(for: stillName.replacingOccurrences(of: ".adjustment", with: ""))
                : item.uploadFilename
            let url = scratch.appendingPathComponent(UUID().uuidString, isDirectory: false)
            try await OriginalResources.write(item.resource, to: url)
            let sha = try Sha256File.hex(url)
            exported.append(
                Exported(
                    file: BackupFile(
                        localID: asset.localIdentifier,
                        filename: filename,
                        sha256: sha,
                        isAdjustment: adjustment
                    ),
                    url: url
                )
            )
        }
        return exported
    }
}
