// SPDX-License-Identifier: Apache-2.0

import Foundation

/// Where a movie plays from. A local file is the photo itself. A remote URL
/// is the paired Mac, and the player sends the device token with each range.
enum MediaSource: Equatable, Sendable {
    case file(URL)
    case remote(url: URL, token: String)
}

enum MediaPlayback {
    static let httpHeaderFieldsKey = "AVURLAssetHTTPHeaderFieldsKey"
    static let videoExtensions: Set<String> = ["mov", "mp4", "m4v"]

    static func isVideo(name: String) -> Bool {
        let ext = URL(fileURLWithPath: name).pathExtension.lowercased()
        return videoExtensions.contains(ext)
    }

    static func authorizationValue(token: String) -> String {
        "Bearer \(token)"
    }

    static func assetHeaderFields(token: String) -> [String: String] {
        ["Authorization": authorizationValue(token: token)]
    }
}
