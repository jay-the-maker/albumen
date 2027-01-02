// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import Foundation
import ImageIO
import SQLite3

/// One detected face or animal. The embedding is a feature print, not a photo.
struct FaceEmbedding: Equatable, Sendable {
    var path: String
    var kind: String
    var species: String?
    var x: Double
    var y: Double
    var width: Double
    var height: Double
    var values: [Double]
}

/// A person or a pet album. People and pets never share a cluster.
struct PeopleCluster: Equatable, Identifiable, Sendable {
    var id: String
    var kind: String
    var species: String?
    var name: String
    var hidden: Bool
    var coverPath: String
    var cropX: Double
    var cropY: Double
    var cropW: Double
    var cropH: Double
    var members: [String]
    var centroid: [Double]
    var favorite: Bool = false
    /// How many photos, when the Mac sent the album without its photo list.
    var memberCount: Int = 0

    /// The photo count to show. A phone holds only the count until a person is opened.
    var photoCount: Int { members.isEmpty ? memberCount : members.count }
}

struct MergeSuggestion: Equatable, Identifiable, Sendable {
    var leftID: String
    var rightID: String
    var distance: Double

    var id: String { VisionClusterer.pairKey(leftID, rightID) }

    func other(than id: String) -> String {
        leftID == id ? rightID : leftID
    }
}

struct NamedAlbum: Equatable, Sendable {
    var name: String
    var photoIDs: Set<String>
}

enum VisionClusterer {
    /// Cosine distance at or below this joins a detection to a cluster.
    static let joinDistance = 0.42
    /// Near-duplicates that did not auto-join still surface as suggestions.
    static let suggestDistance = 0.62

    static func cosineDistance(_ left: [Double], _ right: [Double]) -> Double {
        let count = min(left.count, right.count)
        if count == 0 { return 1 }
        var dot = 0.0
        var leftNorm = 0.0
        var rightNorm = 0.0
        for index in 0..<count {
            dot += left[index] * right[index]
            leftNorm += left[index] * left[index]
            rightNorm += right[index] * right[index]
        }
        let scale = leftNorm.squareRoot() * rightNorm.squareRoot()
        if scale == 0 { return 1 }
        return 1 - (dot / scale)
    }

    static func assign(_ faces: [FaceEmbedding], to clusters: [PeopleCluster]) -> [PeopleCluster] {
        var clusters = clusters
        for face in faces {
            var best: (Int, Double)?
            for index in clusters.indices where compatible(clusters[index], face) {
                let distance = cosineDistance(face.values, clusters[index].centroid)
                if best == nil || distance < best!.1 {
                    best = (index, distance)
                }
            }
            if let best, best.1 <= joinDistance {
                var cluster = clusters[best.0]
                if !cluster.members.contains(face.path) {
                    cluster.members.append(face.path)
                }
                cluster.centroid = average(cluster.centroid, face.values)
                clusters[best.0] = cluster
            } else {
                clusters.append(
                    PeopleCluster(
                        id: "c-\(face.kind)-\(clusters.count + 1)",
                        kind: face.kind,
                        species: face.species,
                        name: "",
                        hidden: false,
                        coverPath: face.path,
                        cropX: face.x,
                        cropY: face.y,
                        cropW: face.width,
                        cropH: face.height,
                        members: [face.path],
                        centroid: face.values
                    )
                )
            }
        }
        return clusters
    }

    static func rename(_ clusters: [PeopleCluster], id: String, name: String) -> [PeopleCluster] {
        clusters.map { cluster in
            guard cluster.id == id else { return cluster }
            var copy = cluster
            copy.name = name
            return copy
        }
    }

    static func setHidden(_ clusters: [PeopleCluster], id: String, hidden: Bool) -> [PeopleCluster] {
        clusters.map { cluster in
            guard cluster.id == id else { return cluster }
            var copy = cluster
            copy.hidden = hidden
            return copy
        }
    }

    static func merge(_ clusters: [PeopleCluster], source: String, into target: String) -> [PeopleCluster]? {
        guard source != target,
              let from = clusters.first(where: { $0.id == source }),
              let into = clusters.first(where: { $0.id == target }),
              from.kind == into.kind
        else { return nil }
        var next = clusters.filter { $0.id != source }
        guard let index = next.firstIndex(where: { $0.id == target }) else { return nil }
        for member in from.members where !next[index].members.contains(member) {
            next[index].members.append(member)
        }
        next[index].centroid = average(next[index].centroid, from.centroid)
        if next[index].name.isEmpty {
            next[index].name = from.name
        }
        return next
    }

    static func setFavorite(_ clusters: [PeopleCluster], id: String, favorite: Bool) -> [PeopleCluster] {
        clusters.map { cluster in
            guard cluster.id == id else { return cluster }
            var copy = cluster
            copy.favorite = favorite
            return copy
        }
    }

    static func setKeyPhoto(_ clusters: [PeopleCluster], id: String, path: String) -> [PeopleCluster] {
        clusters.map { cluster in
            guard cluster.id == id, cluster.members.contains(path) else { return cluster }
            var copy = cluster
            if copy.coverPath != path {
                copy.coverPath = path
                copy.cropX = 0
                copy.cropY = 0
                copy.cropW = 0
                copy.cropH = 0
            }
            return copy
        }
    }

    static func removeMember(_ clusters: [PeopleCluster], id: String, path: String) -> [PeopleCluster] {
        clusters.map { cluster in
            guard cluster.id == id else { return cluster }
            var copy = cluster
            copy.members.removeAll { $0 == path }
            if copy.coverPath == path {
                copy.coverPath = copy.members.first ?? ""
                copy.cropX = 0
                copy.cropY = 0
                copy.cropW = 0
                copy.cropH = 0
            }
            return copy
        }
    }

    static func pairKey(_ left: String, _ right: String) -> String {
        left < right ? "\(left)|\(right)" : "\(right)|\(left)"
    }

    /// Closest same-kind albums first. Hidden albums and dismissed pairs stay out.
    static func mergeSuggestions(
        in clusters: [PeopleCluster],
        rejected: Set<String>
    ) -> [MergeSuggestion] {
        var found: [MergeSuggestion] = []
        for index in clusters.indices where !clusters[index].hidden {
            for other in (index + 1)..<clusters.count where !clusters[other].hidden {
                guard clusters[index].kind == clusters[other].kind else { continue }
                let key = pairKey(clusters[index].id, clusters[other].id)
                if rejected.contains(key) { continue }
                let distance = cosineDistance(clusters[index].centroid, clusters[other].centroid)
                guard distance <= suggestDistance else { continue }
                found.append(
                    MergeSuggestion(
                        leftID: clusters[index].id,
                        rightID: clusters[other].id,
                        distance: distance
                    )
                )
            }
        }
        return found.sorted { $0.distance < $1.distance }
    }

    static func suggestions(for id: String, in clusters: [PeopleCluster], rejected: Set<String>) -> [MergeSuggestion] {
        mergeSuggestions(in: clusters, rejected: rejected).filter { $0.leftID == id || $0.rightID == id }
    }

    static func albums(from clusters: [PeopleCluster]) -> [NamedAlbum] {
        clusters.compactMap { cluster in
            guard !cluster.hidden, !cluster.name.isEmpty else { return nil }
            return NamedAlbum(name: cluster.name, photoIDs: Set(cluster.members))
        }
    }

    private static func compatible(_ cluster: PeopleCluster, _ face: FaceEmbedding) -> Bool {
        if cluster.kind != face.kind { return false }
        if let species = face.species, let existing = cluster.species, species != existing {
            return false
        }
        return true
    }

    private static func average(_ left: [Double], _ right: [Double]) -> [Double] {
        let count = min(left.count, right.count)
        if count == 0 { return right.isEmpty ? left : right }
        return (0..<count).map { (left[$0] + right[$0]) / 2 }
    }
}

enum PeopleStore {
    struct File: Equatable, Sendable {
        var processed: [String]
        var clusters: [PeopleCluster]
        var rejectedPairs: [String] = []
    }

    static func url(dataRoot: URL, libraryPath: String) -> URL {
        dataRoot
            .appendingPathComponent("vision", isDirectory: true)
            .appendingPathComponent(LibraryIdentity.key(libraryPath), isDirectory: true)
            .appendingPathComponent("people-pets.json")
    }

    static func load(dataRoot: URL, libraryPath: String) -> File {
        let file = url(dataRoot: dataRoot, libraryPath: libraryPath)
        guard let data = try? Data(contentsOf: file) else {
            return File(processed: [], clusters: [])
        }
        return decode(data)
    }

    static func save(_ file: File, dataRoot: URL, libraryPath: String) throws {
        let dataPath = LibraryIdentity.canonical(dataRoot.path)
        let library = LibraryIdentity.canonical(libraryPath)
        if library.hasPrefix("/"), dataPath == library || dataPath.hasPrefix(library + "/") {
            throw AnnotationError.insideLibrary
        }
        let payload = encode(file)
        let destination = url(dataRoot: dataRoot, libraryPath: libraryPath)
        let directory = destination.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let temporary = directory.appendingPathComponent(".people-pets.\(UUID().uuidString).tmp")
        try payload.write(to: temporary, options: .atomic)
        if FileManager.default.fileExists(atPath: destination.path) {
            _ = try FileManager.default.replaceItemAt(destination, withItemAt: temporary)
        } else {
            try FileManager.default.moveItem(at: temporary, to: destination)
        }
    }

    static func decode(_ data: Data) -> File {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return File(processed: [], clusters: [])
        }
        let processed = object["processed"] as? [String] ?? []
        let rejected = object["rejected_merge_pairs"] as? [String] ?? []
        let rows = object["clusters"] as? [Any] ?? []
        var clusters: [PeopleCluster] = []
        for row in rows {
            guard let item = row as? [String: Any], let id = item["id"] as? String else { continue }
            let centroid = (item["centroid"] as? [NSNumber])?.map(\.doubleValue)
                ?? (item["centroid"] as? [Double])
                ?? []
            clusters.append(
                PeopleCluster(
                    id: id,
                    kind: item["kind"] as? String ?? "person",
                    species: item["species"] as? String,
                    name: item["name"] as? String ?? "",
                    hidden: item["hidden"] as? Bool ?? false,
                    coverPath: item["cover_path"] as? String ?? "",
                    cropX: number(item["crop_x"]),
                    cropY: number(item["crop_y"]),
                    cropW: number(item["crop_w"]),
                    cropH: number(item["crop_h"]),
                    members: item["members"] as? [String] ?? [],
                    centroid: centroid,
                    favorite: item["favorite"] as? Bool ?? false,
                    memberCount: (item["member_count"] as? NSNumber)?.intValue ?? 0
                )
            )
        }
        return File(processed: processed, clusters: clusters, rejectedPairs: rejected)
    }

    static func encode(_ file: File) -> Data {
        let clusters: [[String: Any]] = file.clusters.map { cluster in
            var row: [String: Any] = [
                "id": cluster.id,
                "kind": cluster.kind,
                "name": cluster.name,
                "hidden": cluster.hidden,
                "cover_path": cluster.coverPath,
                "crop_x": cluster.cropX,
                "crop_y": cluster.cropY,
                "crop_w": cluster.cropW,
                "crop_h": cluster.cropH,
                "members": cluster.members,
                "centroid": cluster.centroid,
                "favorite": cluster.favorite,
            ]
            if let species = cluster.species {
                row["species"] = species
            }
            return row
        }
        let object: [String: Any] = [
            "version": 1,
            "processed": file.processed,
            "rejected_merge_pairs": file.rejectedPairs,
            "clusters": clusters,
        ]
        return (try? JSONSerialization.data(withJSONObject: object, options: [.prettyPrinted, .sortedKeys])) ?? Data()
    }

    private static func number(_ value: Any?) -> Double {
        if let number = value as? Double { return number }
        if let number = value as? NSNumber { return number.doubleValue }
        return 0
    }
}

/// The person or pet currently open in the grid. The centroid stays in the index.
struct PeopleFocus: Equatable, Sendable {
    var id: String
    var name: String
    var coverPath: String
    var cropX: Double
    var cropY: Double
    var cropW: Double
    var cropH: Double
    var members: Set<String>
    var kind: String
    var favorite: Bool

    init(_ cluster: PeopleCluster) {
        id = cluster.id
        name = cluster.name
        coverPath = cluster.coverPath.isEmpty ? (cluster.members.first ?? "") : cluster.coverPath
        cropX = cluster.cropX
        cropY = cluster.cropY
        cropW = cluster.cropW
        cropH = cluster.cropH
        members = Set(cluster.members)
        kind = cluster.kind
        favorite = cluster.favorite
    }
}

final class FaceImageBox: @unchecked Sendable {
    let image: CGImage
    init(_ image: CGImage) { self.image = image }
}

extension FaceImageBox {
    /// Reads a saved face thumbnail. Call it off the main thread.
    static func read(dataRoot: URL, libraryPath: String, clusterID: String) -> FaceImageBox? {
        FaceThumbStore.read(dataRoot: dataRoot, libraryPath: libraryPath, clusterID: clusterID).map(FaceImageBox.init)
    }
}

/// Vision face boxes use a bottom-left origin. Pixels use a top-left origin.
enum FaceCrop {
    static func pixelRect(
        x: Double,
        y: Double,
        width: Double,
        height: Double,
        imageWidth: Int,
        imageHeight: Int
    ) -> CGRect {
        guard imageWidth > 0, imageHeight > 0 else { return .zero }
        if width <= 0 || height <= 0 {
            return fallbackRect(imageWidth: imageWidth, imageHeight: imageHeight)
        }
        let pixelX = x * Double(imageWidth)
        let pixelY = (1 - y - height) * Double(imageHeight)
        let pixelW = width * Double(imageWidth)
        let pixelH = height * Double(imageHeight)
        return clamped(
            CGRect(x: pixelX, y: pixelY, width: pixelW, height: pixelH),
            imageWidth: imageWidth,
            imageHeight: imageHeight
        )
    }

    /// A square from the upper middle when a cluster has photos but no box.
    static func fallbackRect(imageWidth: Int, imageHeight: Int) -> CGRect {
        guard imageWidth > 0, imageHeight > 0 else { return .zero }
        let side = Double(min(imageWidth, imageHeight)) * 0.62
        let originX = (Double(imageWidth) - side) / 2
        let originY = Double(imageHeight) * 0.08
        return clamped(
            CGRect(x: originX, y: originY, width: side, height: side),
            imageWidth: imageWidth,
            imageHeight: imageHeight
        )
    }

    /// How much larger than the detected face the square crop is, so hair and chin stay in view.
    static let padding = 1.6
    /// Longest side of a saved face crop. Enough for a large tile on a Retina display.
    static let savedSide = 512

    /// A square centered on the face, padded, and moved inside the image near an edge.
    static func squareRect(
        x: Double,
        y: Double,
        width: Double,
        height: Double,
        imageWidth: Int,
        imageHeight: Int
    ) -> CGRect {
        let box = pixelRect(
            x: x,
            y: y,
            width: width,
            height: height,
            imageWidth: imageWidth,
            imageHeight: imageHeight
        )
        guard imageWidth > 0, imageHeight > 0, box.width > 0, box.height > 0 else { return box }
        let limit = Double(min(imageWidth, imageHeight))
        let side = min(max(box.width, box.height) * padding, limit)
        var originX = box.midX - side / 2
        var originY = box.midY - side / 2
        originX = min(max(originX, 0), Double(imageWidth) - side)
        originY = min(max(originY, 0), Double(imageHeight) - side)
        return CGRect(x: originX, y: originY, width: side, height: side)
    }

    /// The padded square face crop, scaled down only when it is larger than savedSide.
    static func portrait(_ image: CGImage, x: Double, y: Double, width: Double, height: Double) -> CGImage? {
        let rect = squareRect(
            x: x,
            y: y,
            width: width,
            height: height,
            imageWidth: image.width,
            imageHeight: image.height
        )
        let integral = CGRect(
            x: rect.origin.x.rounded(.down),
            y: rect.origin.y.rounded(.down),
            width: max(rect.width.rounded(), 1),
            height: max(rect.height.rounded(), 1)
        )
        let fitted = clamped(integral, imageWidth: image.width, imageHeight: image.height)
        guard let cropped = image.cropping(to: fitted) else { return nil }
        let side = max(cropped.width, cropped.height)
        guard side > savedSide else { return cropped }
        let scale = Double(savedSide) / Double(side)
        let w = max(Int((Double(cropped.width) * scale).rounded()), 1)
        let h = max(Int((Double(cropped.height) * scale).rounded()), 1)
        guard let context = CGContext(
            data: nil,
            width: w,
            height: h,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else { return cropped }
        context.interpolationQuality = .high
        context.draw(cropped, in: CGRect(x: 0, y: 0, width: w, height: h))
        return context.makeImage() ?? cropped
    }

    static func crop(_ image: CGImage, x: Double, y: Double, width: Double, height: Double) -> CGImage? {
        let rect = pixelRect(
            x: x,
            y: y,
            width: width,
            height: height,
            imageWidth: image.width,
            imageHeight: image.height
        )
        let integral = CGRect(
            x: rect.origin.x.rounded(.down),
            y: rect.origin.y.rounded(.down),
            width: max(rect.width.rounded(.up), 1),
            height: max(rect.height.rounded(.up), 1)
        )
        let fitted = clamped(
            integral,
            imageWidth: image.width,
            imageHeight: image.height
        )
        return image.cropping(to: fitted)
    }

    private static func clamped(_ rect: CGRect, imageWidth: Int, imageHeight: Int) -> CGRect {
        let bounds = CGRect(x: 0, y: 0, width: imageWidth, height: imageHeight)
        let fitted = rect.intersection(bounds)
        if fitted.width < 1 || fitted.height < 1 {
            return CGRect(x: 0, y: 0, width: min(1, imageWidth), height: min(1, imageHeight))
        }
        return fitted
    }
}

/// Face crops live next to the people index, never in the photo folder.
enum FaceThumbStore {
    /// Version 2 files hold the padded square crop from the grid preview.
    /// Earlier files were tight crops of small browser thumbnails, so they are not read.
    static func file(dataRoot: URL, libraryPath: String, clusterID: String) -> URL {
        directory(dataRoot: dataRoot, libraryPath: libraryPath)
            .appendingPathComponent(safe(clusterID) + ".v2.jpg")
    }

    static func legacyFile(dataRoot: URL, libraryPath: String, clusterID: String) -> URL {
        directory(dataRoot: dataRoot, libraryPath: libraryPath)
            .appendingPathComponent(safe(clusterID) + ".jpg")
    }

    private static func directory(dataRoot: URL, libraryPath: String) -> URL {
        dataRoot
            .appendingPathComponent("vision", isDirectory: true)
            .appendingPathComponent(LibraryIdentity.key(libraryPath), isDirectory: true)
            .appendingPathComponent("thumbs", isDirectory: true)
    }

    static func read(dataRoot: URL, libraryPath: String, clusterID: String) -> CGImage? {
        let url = file(dataRoot: dataRoot, libraryPath: libraryPath, clusterID: clusterID)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    static func write(
        _ image: CGImage,
        dataRoot: URL,
        libraryPath: String,
        clusterID: String
    ) {
        let dataPath = LibraryIdentity.canonical(dataRoot.path)
        let library = LibraryIdentity.canonical(libraryPath)
        if library.hasPrefix("/"), dataPath == library || dataPath.hasPrefix(library + "/") {
            return
        }
        let destination = file(dataRoot: dataRoot, libraryPath: libraryPath, clusterID: clusterID)
        let directory = destination.deletingLastPathComponent()
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        guard let destinationStream = CGImageDestinationCreateWithURL(
            destination as CFURL,
            "public.jpeg" as CFString,
            1,
            nil
        ) else { return }
        CGImageDestinationAddImage(
            destinationStream,
            image,
            [kCGImageDestinationLossyCompressionQuality: 0.82] as CFDictionary
        )
        CGImageDestinationFinalize(destinationStream)
    }

    static func remove(dataRoot: URL, libraryPath: String, clusterID: String) {
        for url in [
            file(dataRoot: dataRoot, libraryPath: libraryPath, clusterID: clusterID),
            legacyFile(dataRoot: dataRoot, libraryPath: libraryPath, clusterID: clusterID),
        ] where FileManager.default.fileExists(atPath: url.path) {
            try? FileManager.default.removeItem(at: url)
        }
    }

    private static func safe(_ clusterID: String) -> String {
        let cleaned = clusterID.map { character -> Character in
            if character.isLetter || character.isNumber || character == "-" { return character }
            return "-"
        }
        let text = String(cleaned)
        return text.isEmpty ? "cluster" : text
    }
}

/// One rename, merge, or other people edit. The journal is the record that
/// survives an indexer save.
enum PeopleEdit: Equatable, Sendable {
    case rename(id: String, name: String)
    case hide(id: String, hidden: Bool)
    case favorite(id: String, favorite: Bool)
    case keyPhoto(id: String, path: String)
    case removeMember(id: String, path: String)
    case merge(source: String, into: String)
    case dismiss(left: String, right: String)

    var requestBody: [String: Any] {
        switch self {
        case let .rename(id, name):
            return ["action": "rename", "id": id, "name": name]
        case let .hide(id, hidden):
            return ["action": "hide", "id": id, "hidden": hidden]
        case let .favorite(id, favorite):
            return ["action": "favorite", "id": id, "favorite": favorite]
        case let .keyPhoto(id, path):
            return ["action": "key_photo", "id": id, "path": path]
        case let .removeMember(id, path):
            return ["action": "remove_member", "id": id, "path": path]
        case let .merge(source, into):
            return ["action": "merge", "source": source, "into": into]
        case let .dismiss(left, right):
            return ["action": "dismiss_merge", "source": left, "into": right]
        }
    }
}

struct PeopleEditLog: Equatable, Sendable {
    var edits: [PeopleEdit] = []

    func apply(to file: PeopleStore.File) -> PeopleStore.File {
        var file = file
        for edit in edits {
            file = applying(edit, to: file)
        }
        return file
    }

    private func applying(_ edit: PeopleEdit, to file: PeopleStore.File) -> PeopleStore.File {
        var file = file
        switch edit {
        case let .rename(id, name):
            file.clusters = VisionClusterer.rename(file.clusters, id: id, name: name)
        case let .hide(id, hidden):
            file.clusters = VisionClusterer.setHidden(file.clusters, id: id, hidden: hidden)
        case let .favorite(id, favorite):
            file.clusters = VisionClusterer.setFavorite(file.clusters, id: id, favorite: favorite)
        case let .keyPhoto(id, path):
            file.clusters = VisionClusterer.setKeyPhoto(file.clusters, id: id, path: path)
        case let .removeMember(id, path):
            file.clusters = VisionClusterer.removeMember(file.clusters, id: id, path: path)
            if let cluster = file.clusters.first(where: { $0.id == id }), cluster.members.isEmpty {
                file.clusters = VisionClusterer.setHidden(file.clusters, id: id, hidden: true)
            }
        case let .merge(source, into):
            if let merged = VisionClusterer.merge(file.clusters, source: source, into: into) {
                file.clusters = merged
            }
        case let .dismiss(left, right):
            let key = VisionClusterer.pairKey(left, right)
            if !file.rejectedPairs.contains(key) {
                file.rejectedPairs.append(key)
            }
        }
        return file
    }
}

/// The journal lives beside `people-pets.json`, in the data folder.
enum PeopleEditStore {
    static func url(dataRoot: URL, libraryPath: String) -> URL {
        PeopleStore.url(dataRoot: dataRoot, libraryPath: libraryPath)
            .deletingLastPathComponent()
            .appendingPathComponent("people-edits.json")
    }

    static func load(dataRoot: URL, libraryPath: String) -> PeopleEditLog {
        let file = url(dataRoot: dataRoot, libraryPath: libraryPath)
        guard let data = try? Data(contentsOf: file) else { return PeopleEditLog() }
        return decode(data)
    }

    static func save(_ log: PeopleEditLog, dataRoot: URL, libraryPath: String) throws {
        try refuseInsideLibrary(dataRoot: dataRoot, libraryPath: libraryPath)
        let payload = encode(log)
        let destination = url(dataRoot: dataRoot, libraryPath: libraryPath)
        let directory = destination.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let temporary = directory.appendingPathComponent(".people-edits.\(UUID().uuidString).tmp")
        try payload.write(to: temporary, options: .atomic)
        if FileManager.default.fileExists(atPath: destination.path) {
            _ = try FileManager.default.replaceItemAt(destination, withItemAt: temporary)
        } else {
            try FileManager.default.moveItem(at: temporary, to: destination)
        }
    }

    static func decode(_ data: Data) -> PeopleEditLog {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rows = object["edits"] as? [Any]
        else { return PeopleEditLog() }
        var edits: [PeopleEdit] = []
        for row in rows {
            guard let item = row as? [String: Any], let op = item["op"] as? String else { continue }
            switch op {
            case "rename":
                if let id = item["id"] as? String {
                    edits.append(.rename(id: id, name: item["name"] as? String ?? ""))
                }
            case "hide":
                if let id = item["id"] as? String, let hidden = item["hidden"] as? Bool {
                    edits.append(.hide(id: id, hidden: hidden))
                }
            case "favorite":
                if let id = item["id"] as? String, let favorite = item["favorite"] as? Bool {
                    edits.append(.favorite(id: id, favorite: favorite))
                }
            case "key_photo":
                if let id = item["id"] as? String, let path = item["path"] as? String {
                    edits.append(.keyPhoto(id: id, path: path))
                }
            case "remove_member":
                if let id = item["id"] as? String, let path = item["path"] as? String {
                    edits.append(.removeMember(id: id, path: path))
                }
            case "merge":
                if let source = item["source"] as? String, let into = item["into"] as? String {
                    edits.append(.merge(source: source, into: into))
                }
            case "dismiss_merge":
                if let left = item["source"] as? String, let right = item["into"] as? String {
                    edits.append(.dismiss(left: left, right: right))
                }
            default:
                continue
            }
        }
        return PeopleEditLog(edits: edits)
    }

    static func encode(_ log: PeopleEditLog) -> Data {
        let rows: [[String: Any]] = log.edits.map { edit in
            switch edit {
            case let .rename(id, name):
                return ["op": "rename", "id": id, "name": name]
            case let .hide(id, hidden):
                return ["op": "hide", "id": id, "hidden": hidden]
            case let .favorite(id, favorite):
                return ["op": "favorite", "id": id, "favorite": favorite]
            case let .keyPhoto(id, path):
                return ["op": "key_photo", "id": id, "path": path]
            case let .removeMember(id, path):
                return ["op": "remove_member", "id": id, "path": path]
            case let .merge(source, into):
                return ["op": "merge", "source": source, "into": into]
            case let .dismiss(left, right):
                return ["op": "dismiss_merge", "source": left, "into": right]
            }
        }
        let object: [String: Any] = ["version": 1, "edits": rows]
        return (try? JSONSerialization.data(withJSONObject: object, options: [.prettyPrinted, .sortedKeys])) ?? Data()
    }

    private static func refuseInsideLibrary(dataRoot: URL, libraryPath: String) throws {
        let dataPath = LibraryIdentity.canonical(dataRoot.path)
        let library = LibraryIdentity.canonical(libraryPath)
        if library.hasPrefix("/"), dataPath == library || dataPath.hasPrefix(library + "/") {
            throw AnnotationError.insideLibrary
        }
    }
}

/// The only writer of the people file for one library. Indexing and edits
/// take turns here, and every save replays the edit journal.
actor PeopleCatalog {
    struct Snapshot: Sendable {
        var file: PeopleStore.File
        var revision: Int
    }

    private let dataRoot: URL
    private let libraryPath: String
    private var file: PeopleStore.File
    private var log: PeopleEditLog
    private var revision = 0
    private var lastSave = Date()
    private let saveEvery: TimeInterval = 30

    init(dataRoot: URL, libraryPath: String) {
        self.dataRoot = dataRoot
        self.libraryPath = libraryPath
        let loadedLog = PeopleEditStore.load(dataRoot: dataRoot, libraryPath: libraryPath)
        log = loadedLog
        let raw = PeopleStore.load(dataRoot: dataRoot, libraryPath: libraryPath)
        let resolved = loadedLog.apply(to: raw)
        file = resolved
        if resolved != raw {
            try? PeopleStore.save(resolved, dataRoot: dataRoot, libraryPath: libraryPath)
        }
    }

    func snapshot() -> Snapshot {
        Snapshot(file: file, revision: revision)
    }

    func apply(_ edit: PeopleEdit) throws -> Snapshot {
        var next = log
        next.edits.append(edit)
        try PeopleEditStore.save(next, dataRoot: dataRoot, libraryPath: libraryPath)
        log = next
        file = PeopleEditLog(edits: [edit]).apply(to: file)
        revision += 1
        if (try? PeopleStore.save(file, dataRoot: dataRoot, libraryPath: libraryPath)) != nil {
            lastSave = Date()
        }
        return snapshot()
    }

    /// Adds detections to the clusters currently stored, after the journal.
    func absorb(_ faces: [FaceEmbedding], batch: [String], forceSave: Bool) -> Snapshot {
        file = log.apply(to: file)
        file.clusters = VisionClusterer.assign(faces, to: file.clusters)
        for id in batch where !file.processed.contains(id) {
            file.processed.append(id)
        }
        // A face found in this batch follows a merge or removal recorded while
        // the photo was being read.
        file = log.apply(to: file)
        revision += 1
        saveIfDue(force: forceSave)
        return snapshot()
    }

    func finish() -> Snapshot {
        file = log.apply(to: file)
        revision += 1
        saveIfDue(force: true)
        return snapshot()
    }

    /// A periodic save of the indexer's own cluster copy. The journal is
    /// applied first, so a rename or merge made while that copy was in flight
    /// is still in the stored file. Members that exist only on the live file
    /// are kept.
    func integrateWorkingCopy(_ working: PeopleStore.File, forceSave: Bool) -> Snapshot {
        var merged = log.apply(to: working)
        for id in file.processed where !merged.processed.contains(id) {
            merged.processed.append(id)
        }
        for pair in file.rejectedPairs where !merged.rejectedPairs.contains(pair) {
            merged.rejectedPairs.append(pair)
        }
        merged.clusters = unionMembers(live: file.clusters, onto: merged.clusters)
        merged = log.apply(to: merged)
        file = merged
        revision += 1
        saveIfDue(force: forceSave)
        return snapshot()
    }

    private func saveIfDue(force: Bool) {
        let due = force || Date().timeIntervalSince(lastSave) >= saveEvery
        guard due else { return }
        if (try? PeopleStore.save(file, dataRoot: dataRoot, libraryPath: libraryPath)) != nil {
            lastSave = Date()
        }
    }

    /// Adds live members onto clusters the journal kept. A cluster the journal
    /// removed stays removed.
    private func unionMembers(live: [PeopleCluster], onto resolved: [PeopleCluster]) -> [PeopleCluster] {
        var resolved = resolved
        for cluster in live {
            guard let index = resolved.firstIndex(where: { $0.id == cluster.id }) else { continue }
            for member in cluster.members where !resolved[index].members.contains(member) {
                resolved[index].members.append(member)
            }
        }
        return resolved
    }
}

/// Reads a grid preview that Albumen already saved in its data folder.
/// It never opens an original photo.
enum GridPreviewReader {
    static func image(dataRoot: URL, paths: [String]) -> CGImage? {
        let previews = dataRoot.appendingPathComponent("previews", isDirectory: true)
        let index = previews.appendingPathComponent("grid.sqlite")
        guard FileManager.default.fileExists(atPath: index.path) else { return nil }
        var db: OpaquePointer?
        guard sqlite3_open_v2(index.path, &db, SQLITE_OPEN_READONLY, nil) == SQLITE_OK, let db else {
            sqlite3_close(db)
            return nil
        }
        defer { sqlite3_close(db) }
        for path in paths where !path.isEmpty {
            guard let hash = hash(db, path: path) else { continue }
            let file = previews
                .appendingPathComponent("grid", isDirectory: true)
                .appendingPathComponent(String(hash.prefix(2)), isDirectory: true)
                .appendingPathComponent(hash + ".jpg")
            guard let source = CGImageSourceCreateWithURL(file as CFURL, nil),
                  let image = CGImageSourceCreateImageAtIndex(source, 0, nil)
            else { continue }
            return image
        }
        return nil
    }

    private static func hash(_ db: OpaquePointer, path: String) -> String? {
        var statement: OpaquePointer?
        guard sqlite3_prepare_v2(db, "SELECT hash FROM grid WHERE path = ?1 LIMIT 1", -1, &statement, nil) == SQLITE_OK else {
            return nil
        }
        defer { sqlite3_finalize(statement) }
        let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)
        sqlite3_bind_text(statement, 1, path, -1, transient)
        guard sqlite3_step(statement) == SQLITE_ROW, let text = sqlite3_column_text(statement, 0) else { return nil }
        let hash = String(cString: text)
        guard !hash.isEmpty, hash.allSatisfy({ $0.isHexDigit }) else { return nil }
        return hash
    }
}
