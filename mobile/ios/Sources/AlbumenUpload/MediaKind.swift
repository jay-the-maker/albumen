// SPDX-License-Identifier: Apache-2.0

import Foundation

public enum MediaKind {
    public static let order = [
        "videos", "panoramas", "slomo", "live_photos", "spatial", "spatial_3d", "raw", "screenshots", "animated",
    ]

    public static func kind(forName name: String) -> String {
        let ext = (name as NSString).pathExtension.lowercased()
        if ["mov", "mp4", "m4v", "avi", "mkv", "3gp", "mts", "m2ts", "webm", "wmv", "insv"].contains(ext) {
            return "video"
        }
        if ["usdz", "usd", "usda", "usdc", "glb", "gltf", "ply", "splat", "obj", "stl", "3mf", "insp"].contains(ext) {
            return "model3d"
        }
        return "photo"
    }

    public static func mediaTypes(name: String, width: Int? = nil, height: Int? = nil, fps: Double? = nil, siblings: [String] = []) -> [String] {
        let ext = (name as NSString).pathExtension.lowercased()
        let names = siblings.isEmpty ? [name] : siblings
        var tags: [String] = []
        let mine = stem(name)
        let liveStill = ["jpg", "jpeg", "heic", "heif"].contains(ext) && names.contains { stem($0) == mine && ($0 as NSString).pathExtension.lowercased() == "mov" }
        let liveCompanion = ext == "mov" && names.contains {
            let other = ($0 as NSString).pathExtension.lowercased()
            return stem($0) == mine && ["jpg", "jpeg", "heic", "heif"].contains(other)
        }
        if ["mov", "mp4", "m4v", "avi", "mkv", "3gp", "mts", "m2ts", "webm", "wmv", "insv"].contains(ext), !liveCompanion {
            tags.append("videos")
        }
        if (fps ?? 0) >= 100 || name.uppercased().contains("SLOMO") { tags.append("slomo") }
        if name.uppercased().contains("PANO") || (width != nil && height != nil && height! > 0 && Double(width!) / Double(height!) >= 2.2) {
            tags.append("panoramas")
        }
        if liveStill { tags.append("live_photos") }
        if ["usdz", "usd", "usda", "usdc", "glb", "gltf", "ply", "splat", "obj", "stl", "3mf", "insp", "insv"].contains(ext) {
            tags.append("spatial_3d")
        }
        if ["dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2", "srw", "pef"].contains(ext) { tags.append("raw") }
        let lower = name.lowercased()
        if lower.contains("screenshot") || lower.contains("screen shot") { tags.append("screenshots") }
        if ext == "gif" { tags.append("animated") }
        return tags
    }

    public static func filter(_ items: [(name: String, types: [String])], slug: String) -> [String] {
        items.filter { $0.types.contains(slug) }.map(\.name)
    }

    public static func countLine(_ count: Int, mixed: Bool) -> String {
        let noun: String
        if mixed {
            noun = count == 1 ? "item" : "items"
        } else {
            noun = count == 1 ? "photo" : "photos"
        }
        return "\(grouped(count)) \(noun)"
    }

    public static func grouped(_ count: Int) -> String {
        let digits = String(max(count, 0))
        var out = ""
        for (offset, character) in digits.reversed().enumerated() {
            if offset > 0 && offset.isMultiple(of: 3) { out.append(",") }
            out.append(character)
        }
        return String(out.reversed())
    }

    private static func stem(_ name: String) -> String {
        let base = (name as NSString).lastPathComponent
        if let dot = base.lastIndex(of: "."), dot != base.startIndex {
            return String(base[..<dot]).lowercased()
        }
        return base.lowercased()
    }
}
