// SPDX-License-Identifier: Apache-2.0

import Foundation
import ImageIO

/// Reads stills in a folder. Files are opened for reading. Nothing is created
/// in the folder, and symbolic links are left alone.
enum FolderLibrary {
    static let extensions: Set<String> = [
        "jpg", "jpeg", "png", "heic", "heif", "tif", "tiff", "gif", "webp",
    ]

    static func photos(in root: URL) throws -> [LibraryPhoto] {
        try AlbumenDataFolder.refuseInsideLibrary(root)
        let keys: Set<URLResourceKey> = [
            .isRegularFileKey,
            .isSymbolicLinkKey,
            .isDirectoryKey,
            .creationDateKey,
            .contentModificationDateKey,
        ]
        guard let enumerator = FileManager.default.enumerator(
            at: root,
            includingPropertiesForKeys: Array(keys),
            options: [.skipsHiddenFiles, .skipsPackageDescendants]
        ) else { throw AlbumenDataFolder.Failure.unreadable }

        let rootPath = root.resolvingSymlinksInPath().standardizedFileURL.path
        let rootPrefix = rootPath.hasSuffix("/") ? rootPath : rootPath + "/"
        var items: [LibraryPhoto] = []
        while let item = enumerator.nextObject() as? URL {
            guard let values = try? item.resourceValues(forKeys: keys) else { continue }
            if values.isSymbolicLink == true {
                enumerator.skipDescendants()
                continue
            }
            if values.isDirectory == true { continue }
            guard values.isRegularFile == true else { continue }
            let ext = item.pathExtension.lowercased()
            guard extensions.contains(ext) else { continue }
            let resolved = item.resolvingSymlinksInPath().standardizedFileURL.path
            guard resolved == rootPath || resolved.hasPrefix(rootPrefix) else { continue }
            let captured = captureDate(url: item) ?? values.creationDate ?? values.contentModificationDate
            let day = captured.map(CaptureDate.isoDay) ?? ""
            items.append(
                LibraryPhoto(
                    id: item.path,
                    name: item.lastPathComponent,
                    date: captured,
                    day: day,
                    fileURL: item,
                    assetLocalID: nil
                )
            )
        }
        return sortNewestFirst(items)
    }

    static func sortNewestFirst(_ items: [LibraryPhoto]) -> [LibraryPhoto] {
        items.sorted { left, right in
            switch (left.date, right.date) {
            case let (l?, r?) where l != r:
                return l > r
            case (_?, nil):
                return true
            case (nil, _?):
                return false
            default:
                return left.name.localizedStandardCompare(right.name) == .orderedAscending
            }
        }
    }

    /// DateTimeOriginal, then the TIFF date. The file is only read.
    static func captureDate(url: URL) -> Date? {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, [kCGImageSourceShouldCache: false] as CFDictionary),
              let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
        else { return nil }
        if let exif = props[kCGImagePropertyExifDictionary] as? [CFString: Any],
           let raw = exif[kCGImagePropertyExifDateTimeOriginal] as? String,
           let date = CaptureDate.parseExif(raw) {
            return date
        }
        if let tiff = props[kCGImagePropertyTIFFDictionary] as? [CFString: Any],
           let raw = tiff[kCGImagePropertyTIFFDateTime] as? String,
           let date = CaptureDate.parseExif(raw) {
            return date
        }
        return nil
    }
}
