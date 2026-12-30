// SPDX-License-Identifier: Apache-2.0

import Foundation

/// Smart collections. The kind comes from the filename, and a paired Live
/// Photo is noticed from the other names in the same folder.
enum MediaKind {
    static let extensions: Set<String> = [
        "jpg", "jpeg", "png", "heic", "heif", "webp", "gif", "tif", "tiff", "bmp", "avif",
        "dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2", "srw", "pef",
        "mov", "mp4", "m4v", "avi", "mkv", "3gp", "mts", "m2ts", "webm", "wmv", "insv",
        "usdz", "usd", "usda", "usdc", "glb", "gltf", "ply", "splat", "obj", "stl", "3mf", "insp",
    ]

    static let order = [
        "videos", "panoramas", "slomo", "live_photos", "spatial", "spatial_3d", "raw", "screenshots", "animated",
    ]

    static func ext(_ name: String) -> String {
        (name as NSString).pathExtension.lowercased()
    }

    static func kind(forName name: String) -> String {
        let ext = ext(name)
        if ["mov", "mp4", "m4v", "avi", "mkv", "3gp", "mts", "m2ts", "webm", "wmv", "insv"].contains(ext) {
            return "video"
        }
        if ["usdz", "usd", "usda", "usdc", "glb", "gltf", "ply", "splat", "obj", "stl", "3mf", "insp"].contains(ext) {
            return "model3d"
        }
        return "photo"
    }

    static func mediaTypes(
        name: String,
        width: Int? = nil,
        height: Int? = nil,
        fps: Double? = nil,
        animated: Bool? = nil,
        comment: String? = nil,
        siblings: [String] = []
    ) -> [String] {
        let ext = ext(name)
        let names = siblings.isEmpty ? [name] : siblings
        var tags: [String] = []
        let liveStill = ["jpg", "jpeg", "heic", "heif"].contains(ext) && siblingHas(name, names, ["mov"])
        let liveCompanion = ext == "mov" && siblingHas(name, names, ["jpg", "jpeg", "heic", "heif"])
        if ["mov", "mp4", "m4v", "avi", "mkv", "3gp", "mts", "m2ts", "webm", "wmv", "insv"].contains(ext),
           !liveCompanion {
            tags.append("videos")
        }
        if slomo(name, fps) { tags.append("slomo") }
        if panorama(name, width, height) { tags.append("panoramas") }
        if liveStill { tags.append("live_photos") }
        if spatial(name, ext) { tags.append("spatial_3d") }
        if ["dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2", "srw", "pef"].contains(ext) {
            tags.append("raw")
        }
        if screenshot(name, comment) { tags.append("screenshots") }
        if ext == "gif" || (ext == "webp" && animated == true) { tags.append("animated") }
        return tags
    }

    static func title(_ slug: String) -> String {
        switch slug {
        case "videos": return "Videos"
        case "panoramas": return "Panoramas"
        case "slomo": return "Slo-mo"
        case "live_photos": return "Live Photos"
        case "spatial": return "Spatial"
        case "spatial_3d": return "3D & Spatial"
        case "raw": return "RAW"
        case "screenshots": return "Screenshots"
        case "animated": return "Animated"
        default: return slug
        }
    }

    static func symbol(_ slug: String) -> String {
        switch slug {
        case "videos": return "video"
        case "panoramas": return "pano"
        case "slomo": return "slowmo"
        case "live_photos": return "livephoto"
        case "spatial": return "visionpro"
        case "spatial_3d": return "cube.transparent"
        case "raw": return "camera.aperture"
        case "screenshots": return "camera.viewfinder"
        case "animated": return "sparkles.rectangle.stack"
        default: return "square.grid.2x2"
        }
    }

    static func counts(_ photos: [LibraryPhoto]) -> [String: Int] {
        var totals: [String: Int] = [:]
        for photo in photos {
            for tag in photo.mediaTypes where order.contains(tag) {
                totals[tag, default: 0] += 1
            }
        }
        return totals
    }

    static func filter(_ photos: [LibraryPhoto], slug: String) -> [LibraryPhoto] {
        photos.filter { $0.mediaTypes.contains(slug) }
    }

    static func isMixed(_ photos: [LibraryPhoto]) -> Bool {
        photos.contains { kind(of: $0) != "photo" }
    }

    static func kind(of photo: LibraryPhoto) -> String {
        photo.kind.isEmpty ? kind(forName: photo.name) : photo.kind
    }

    /// A still and its `.mov` share a folder and a filename stem.
    static func noteLivePairs(_ photos: inout [LibraryPhoto]) {
        var mov: Set<String> = []
        var stills: Set<String> = []
        for photo in photos {
            let key = stemKey(photo.id)
            let ext = ext(photo.name)
            if ext == "mov" { mov.insert(key) }
            if ["jpg", "jpeg", "heic", "heif"].contains(ext) { stills.insert(key) }
        }
        for index in photos.indices {
            let key = stemKey(photos[index].id)
            let ext = ext(photos[index].name)
            var tags = photos[index].mediaTypes
            if ["jpg", "jpeg", "heic", "heif"].contains(ext), mov.contains(key), !tags.contains("live_photos") {
                tags.append("live_photos")
            }
            if ext == "mov", stills.contains(key) {
                tags.removeAll { $0 == "videos" }
            }
            photos[index].mediaTypes = tags
        }
    }

    static func resolved(
        name: String,
        kind storedKind: String,
        types: [String],
        width: Int?,
        height: Int?,
        fps: Double?
    ) -> (kind: String, types: [String]) {
        if !types.isEmpty {
            let kind = storedKind.isEmpty ? kind(forName: name) : storedKind
            return (kind, types)
        }
        return (
            storedKind.isEmpty ? kind(forName: name) : storedKind,
            mediaTypes(name: name, width: width, height: height, fps: fps)
        )
    }

    private static func stemKey(_ path: String) -> String {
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

    private static func siblingHas(_ name: String, _ siblings: [String], _ extensions: [String]) -> Bool {
        let mine = stemOnly(name)
        return siblings.contains { other in
            stemOnly(other) == mine && extensions.contains(ext(other))
        }
    }

    private static func stemOnly(_ name: String) -> String {
        let base = (name as NSString).lastPathComponent
        if let dot = base.lastIndex(of: "."), dot != base.startIndex {
            return String(base[..<dot]).lowercased()
        }
        return base.lowercased()
    }

    private static func slomo(_ name: String, _ fps: Double?) -> Bool {
        if let fps, fps >= 100 { return true }
        return name.uppercased().contains("SLOMO")
    }

    private static func panorama(_ name: String, _ width: Int?, _ height: Int?) -> Bool {
        if name.uppercased().contains("PANO") { return true }
        guard let width, let height, height > 0 else { return false }
        return Double(width) / Double(height) >= 2.2
    }

    private static func spatial(_ name: String, _ ext: String) -> Bool {
        if ["usdz", "usd", "usda", "usdc", "glb", "gltf", "ply", "splat", "obj", "stl", "3mf", "insp", "insv"].contains(ext) {
            return true
        }
        let upper = name.uppercased()
        return upper.contains("SPATIAL") || upper.contains("MVHEVC") || upper.contains("MV-HEVC")
    }

    private static func screenshot(_ name: String, _ comment: String?) -> Bool {
        let lower = name.lowercased()
        if lower.contains("screenshot") || lower.contains("screen shot") { return true }
        return (comment ?? "").lowercased().contains("screenshot")
    }
}

enum SpatialPreview {
    /// SceneKit opens these directly. Other 3D files use the asset card.
    static func showsScene(_ name: String) -> Bool {
        ["usdz", "usd", "usda", "usdc", "obj", "stl"].contains(MediaKind.ext(name))
    }
}
