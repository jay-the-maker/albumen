// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import Foundation
import ImageIO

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
    struct File: Equatable {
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
                    favorite: item["favorite"] as? Bool ?? false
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
    static func file(dataRoot: URL, libraryPath: String, clusterID: String) -> URL {
        dataRoot
            .appendingPathComponent("vision", isDirectory: true)
            .appendingPathComponent(LibraryIdentity.key(libraryPath), isDirectory: true)
            .appendingPathComponent("thumbs", isDirectory: true)
            .appendingPathComponent(safe(clusterID) + ".jpg")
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
        let url = file(dataRoot: dataRoot, libraryPath: libraryPath, clusterID: clusterID)
        if FileManager.default.fileExists(atPath: url.path) {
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
