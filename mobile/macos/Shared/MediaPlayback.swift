// SPDX-License-Identifier: Apache-2.0

import Foundation

/// Where a movie plays from. A local file is the photo itself. A remote URL
/// is the paired Mac, and the player sends the device token with each range.
/// A phone asset is a video in this iPhone's own Photos library.
enum MediaSource: Equatable, Sendable {
    case file(URL)
    case remote(url: URL, token: String)
    case phoneAsset(localID: String)
    /// The paired movie of a Live Photo that is still in this iPhone's Photos library.
    case phoneLive(localID: String)
}

enum MediaPlayback {
    static let httpHeaderFieldsKey = "AVURLAssetHTTPHeaderFieldsKey"
    static let videoExtensions: Set<String> = ["mov", "mp4", "m4v"]

    static func isVideo(name: String) -> Bool {
        let ext = URL(fileURLWithPath: name).pathExtension.lowercased()
        return videoExtensions.contains(ext)
    }

    /// True for any item that is a movie. An item on this iPhone is named
    /// "Video" with no extension, so the name alone cannot tell.
    static func wantsPlayer(kind: String, name: String) -> Bool {
        kind == "video" || isVideo(name: name)
    }

    /// The system player handles movie, MPEG-4 and iPhone files. A name with no
    /// extension is a video from this iPhone's Photos library, which it plays.
    static func canPlay(name: String) -> Bool {
        let ext = URL(fileURLWithPath: name).pathExtension.lowercased()
        return ext.isEmpty || videoExtensions.contains(ext)
    }

    /// The movie stored beside a Live Photo still: same folder, same filename
    /// stem, `.mov`. Nil when this item is not a Live Photo still.
    static func liveMoviePath(for photo: LibraryPhoto, in photos: [LibraryPhoto]) -> String? {
        guard photo.mediaTypes.contains("live_photos") else { return nil }
        let ext = MediaKind.ext(photo.name)
        guard ["jpg", "jpeg", "heic", "heif"].contains(ext) else { return nil }
        let key = stemKey(photo.id)
        for candidate in photos {
            guard MediaKind.ext(candidate.name) == "mov" else { continue }
            if stemKey(candidate.id) == key { return candidate.id }
        }
        // The catalog can omit the companion. The archive stores it beside the still.
        let id = photo.id
        guard let dot = id.lastIndex(of: "."), dot != id.startIndex else { return nil }
        return String(id[..<dot]) + ".MOV"
    }

    static func stemKey(_ path: String) -> String {
        let dir: String
        let name: String
        if let slash = path.lastIndex(of: "/") {
            dir = String(path[..<slash])
            name = String(path[path.index(after: slash)...])
        } else {
            dir = ""
            name = path
        }
        let stem: String
        if let dot = name.lastIndex(of: "."), dot != name.startIndex {
            stem = String(name[..<dot])
        } else {
            stem = name
        }
        return "\(dir.lowercased())/\(stem.lowercased())"
    }

    static func authorizationValue(token: String) -> String {
        "Bearer \(token)"
    }

    static func assetHeaderFields(token: String) -> [String: String] {
        ["Authorization": authorizationValue(token: token)]
    }

    /// 0:07, 12:03 or 1:02:03.
    static func clock(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds > 0 else { return "0:00" }
        let total = Int(seconds.rounded(.down))
        let hours = total / 3600
        let minutes = (total % 3600) / 60
        let secs = total % 60
        if hours > 0 {
            return String(format: "%d:%02d:%02d", hours, minutes, secs)
        }
        return String(format: "%d:%02d", minutes, secs)
    }

    /// How far along, from 0 to 1.
    static func fraction(position: Double, duration: Double) -> Double {
        guard position.isFinite, duration.isFinite, duration > 0 else { return 0 }
        return min(max(position / duration, 0), 1)
    }

    /// The time a scrubber position means, kept just inside the end so a
    /// drag to the far right shows the last frame instead of ending playback.
    static func seekTime(fraction: Double, duration: Double) -> Double {
        guard fraction.isFinite, duration.isFinite, duration > 0 else { return 0 }
        let clamped = min(max(fraction, 0), 1)
        return min(clamped * duration, max(duration - 0.05, 0))
    }
}

/// Plain sentences for a video that cannot play.
enum VideoCopy {
    static var macUnreachable: String { "Can't reach \(ConnectionCopy.host(LibraryHostName.paired())) to play this video. Check that it is on and on the same network." }
    static let phoneUnavailable = "This video isn't available on this iPhone right now. If it is in iCloud, check your connection."
    static let unsupported = "This video format can't play on iPhone yet."
    static let loading = "Loading video…"
}

/// Next or previous from a horizontal drag. Zero for a tap, a mostly
/// vertical drag, a short drag, or while a photo is zoomed in.
enum PageSwipe {
    static let minimumDistance: Double = 60

    static func step(dx: Double, dy: Double, allowsPaging: Bool) -> Int {
        guard allowsPaging, abs(dx) >= minimumDistance, abs(dx) > abs(dy) * 1.5 else { return 0 }
        return dx < 0 ? 1 : -1
    }
}

