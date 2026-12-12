// SPDX-License-Identifier: Apache-2.0

import Foundation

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
}

struct NamedAlbum: Equatable, Sendable {
    var name: String
    var photoIDs: Set<String>
}

enum VisionClusterer {
    /// Cosine distance at or below this joins a detection to a cluster.
    static let joinDistance = 0.42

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
                    centroid: centroid
                )
            )
        }
        return File(processed: processed, clusters: clusters)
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
            ]
            if let species = cluster.species {
                row["species"] = species
            }
            return row
        }
        let object: [String: Any] = [
            "version": 1,
            "processed": file.processed,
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
