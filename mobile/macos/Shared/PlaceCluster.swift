// SPDX-License-Identifier: Apache-2.0

import Foundation

/// One geotagged photo. The map clusters these; it does not read the file.
struct GeoPoint: Hashable, Sendable {
    var id: String
    var latitude: Double
    var longitude: Double
}

/// The region currently on screen. Deltas are degrees.
struct MapRegion: Equatable, Sendable {
    var latitude: Double
    var longitude: Double
    var latitudeDelta: Double
    var longitudeDelta: Double

    func contains(_ point: GeoPoint) -> Bool {
        let halfLat = latitudeDelta / 2
        let halfLon = longitudeDelta / 2
        let latOK = point.latitude >= latitude - halfLat && point.latitude <= latitude + halfLat
        let lonOK = point.longitude >= longitude - halfLon && point.longitude <= longitude + halfLon
        return latOK && lonOK
    }
}

/// A pin. A broad zoom holds many photos in one pin.
struct PlaceCluster: Identifiable, Equatable, Sendable {
    var id: String
    var latitude: Double
    var longitude: Double
    var count: Int
    var photoIDs: [String]

    var isSingle: Bool { count == 1 }
}

/// Groups geotagged photos into a grid that matches the visible map.
enum PlaceClusterer {
    /// Columns across the visible region. More columns means smaller pins.
    static let columns = 8

    static func cluster(_ points: [GeoPoint], region: MapRegion, columns: Int = PlaceClusterer.columns) -> [PlaceCluster] {
        let columns = max(columns, 1)
        let latCell = max(region.latitudeDelta / Double(columns), 1e-8)
        let lonCell = max(region.longitudeDelta / Double(columns), 1e-8)
        var buckets: [String: [GeoPoint]] = [:]
        for point in points where region.contains(point) {
            let row = Int((point.latitude / latCell).rounded(.down))
            let col = Int((point.longitude / lonCell).rounded(.down))
            buckets["\(row):\(col)", default: []].append(point)
        }
        return buckets.map { key, group in
            let latitude = group.reduce(0.0) { $0 + $1.latitude } / Double(group.count)
            let longitude = group.reduce(0.0) { $0 + $1.longitude } / Double(group.count)
            return PlaceCluster(
                id: key,
                latitude: latitude,
                longitude: longitude,
                count: group.count,
                photoIDs: group.map(\.id)
            )
        }
    }

    /// A wide cluster should zoom before it opens a grid.
    static func shouldZoom(_ cluster: PlaceCluster, region: MapRegion) -> Bool {
        cluster.count > 1 && region.latitudeDelta > 0.2
    }
}

/// What a tap on a numbered pin does. A wide pin zooms. A tight pin opens the grid.
enum PlaceSelection {
    enum Action: Equatable {
        case zoom(MapRegion)
        case openGrid
    }

    static func handleClusterSelection(
        cluster: PlaceCluster,
        region: MapRegion,
        points: [GeoPoint]
    ) -> Action {
        guard PlaceClusterer.shouldZoom(cluster, region: region) else {
            return .openGrid
        }
        return .zoom(focus(cluster: cluster, points: points, region: region))
    }

    /// A region around the photos in the pin. A pin that still fills the map steps inward.
    private static func focus(cluster: PlaceCluster, points: [GeoPoint], region: MapRegion) -> MapRegion {
        let ids = Set(cluster.photoIDs)
        let members = points.filter { ids.contains($0.id) }
        guard let minLat = members.map(\.latitude).min(),
              let maxLat = members.map(\.latitude).max(),
              let minLon = members.map(\.longitude).min(),
              let maxLon = members.map(\.longitude).max()
        else {
            return stepped(cluster: cluster, region: region)
        }
        let latDelta = max((maxLat - minLat) * 1.4, 0.02)
        let lonDelta = max((maxLon - minLon) * 1.4, 0.02)
        if latDelta > region.latitudeDelta * 0.85 {
            return stepped(cluster: cluster, region: region)
        }
        return MapRegion(
            latitude: (minLat + maxLat) / 2,
            longitude: (minLon + maxLon) / 2,
            latitudeDelta: latDelta,
            longitudeDelta: lonDelta
        )
    }

    private static func stepped(cluster: PlaceCluster, region: MapRegion) -> MapRegion {
        MapRegion(
            latitude: cluster.latitude,
            longitude: cluster.longitude,
            latitudeDelta: max(region.latitudeDelta / 4, 0.02),
            longitudeDelta: max(region.longitudeDelta / 4, 0.02)
        )
    }
}

struct GeoCacheStamp: Equatable, Sendable {
    var size: Int
    var modified: Date?
}

enum GeoCache {
    private static func file(dataRoot: URL, libraryPath: String) -> URL {
        dataRoot
            .appendingPathComponent("geo", isDirectory: true)
            .appendingPathComponent(LibraryIdentity.key(libraryPath) + ".jsonl")
    }

    static func stamp(dataRoot: URL, libraryPath: String) -> GeoCacheStamp? {
        let url = file(dataRoot: dataRoot, libraryPath: libraryPath)
        guard let attrs = try? FileManager.default.attributesOfItem(atPath: url.path) else {
            return nil
        }
        let size = (attrs[.size] as? NSNumber)?.intValue ?? 0
        let modified = attrs[.modificationDate] as? Date
        return GeoCacheStamp(size: size, modified: modified)
    }

    static func points(dataRoot: URL, libraryPath: String) -> [GeoPoint] {
        let file = Self.file(dataRoot: dataRoot, libraryPath: libraryPath)
        guard let text = try? String(contentsOf: file, encoding: .utf8) else { return [] }
        var points: [GeoPoint] = []
        for line in text.split(whereSeparator: \.isNewline) {
            guard let fields = CatalogFields.parse(String(line)),
                  let latitude = fields.latitude,
                  let longitude = fields.longitude,
                  latitude != 0 || longitude != 0
            else { continue }
            points.append(GeoPoint(id: fields.path, latitude: latitude, longitude: longitude))
        }
        return points
    }

    static func merge(catalog photos: [LibraryPhoto], cache: [GeoPoint]) -> [GeoPoint] {
        var catalogIDs = Set<String>()
        catalogIDs.reserveCapacity(photos.count)
        var points: [GeoPoint] = []
        var seen = Set<String>()
        for photo in photos {
            catalogIDs.insert(photo.id)
            if photo.hasPlace, let latitude = photo.latitude, let longitude = photo.longitude {
                if seen.insert(photo.id).inserted {
                    points.append(GeoPoint(id: photo.id, latitude: latitude, longitude: longitude))
                }
            }
        }
        for point in cache where catalogIDs.contains(point.id) && !seen.contains(point.id) {
            points.append(point)
            seen.insert(point.id)
        }
        return points
    }
}

extension GeoPoint {
    static func places(from data: Data) -> [GeoPoint] {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let rows = object["places"] as? [Any]
        else { return [] }
        var points: [GeoPoint] = []
        for row in rows {
            guard let item = row as? [String: Any],
                  let path = item["path"] as? String, !path.isEmpty
            else { continue }
            let latitude = (item["latitude"] as? NSNumber)?.doubleValue ?? (item["latitude"] as? Double)
            let longitude = (item["longitude"] as? NSNumber)?.doubleValue ?? (item["longitude"] as? Double)
            guard let latitude, let longitude, latitude != 0 || longitude != 0 else { continue }
            points.append(GeoPoint(id: path, latitude: latitude, longitude: longitude))
        }
        return points
    }
}
