// SPDX-License-Identifier: Apache-2.0

import Foundation
#if canImport(CoreGraphics)
import CoreGraphics
#endif
#if canImport(ImageIO)
import ImageIO
#endif
#if canImport(Vision)
import Vision
#endif

/// Finds people and pets in a downsized preview. The original file is only read.
enum PeoplePetsIndexer {
    static func detections(at url: URL, path: String) -> [FaceEmbedding] {
        #if canImport(Vision)
        guard let thumbnail = downscale(url) else { return [] }
        let handler = VNImageRequestHandler(cgImage: thumbnail, options: [:])
        let faces = VNDetectFaceRectanglesRequest()
        let animals = VNRecognizeAnimalsRequest()
        do {
            try handler.perform([faces, animals])
        } catch {
            return []
        }
        var found: [FaceEmbedding] = []
        for face in faces.results ?? [] {
            if let embedding = feature(thumbnail, region: face.boundingBox, path: path, kind: "person", species: nil) {
                found.append(embedding)
            }
        }
        for animal in animals.results ?? [] {
            let label = animal.labels.first?.identifier.lowercased()
            let species = label == "dog" || label == "cat" ? label : nil
            if let embedding = feature(thumbnail, region: animal.boundingBox, path: path, kind: "pet", species: species) {
                found.append(embedding)
            }
        }
        return found
        #else
        _ = url
        _ = path
        return []
        #endif
    }

    #if canImport(Vision)
    private static func downscale(_ url: URL) -> CGImage? {
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 480,
            kCGImageSourceShouldCacheImmediately: true,
        ]
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }

    private static func feature(
        _ image: CGImage,
        region: CGRect,
        path: String,
        kind: String,
        species: String?
    ) -> FaceEmbedding? {
        let request = VNGenerateImageFeaturePrintRequest()
        request.regionOfInterest = region
        let handler = VNImageRequestHandler(cgImage: image, options: [:])
        guard (try? handler.perform([request])) != nil,
              let featurePrint = request.results?.first as? VNFeaturePrintObservation
        else { return nil }
        let values = vector(featurePrint)
        guard !values.isEmpty else { return nil }
        return FaceEmbedding(
            path: path,
            kind: kind,
            species: species,
            x: region.origin.x,
            y: region.origin.y,
            width: region.size.width,
            height: region.size.height,
            values: values
        )
    }

    private static func vector(_ featurePrint: VNFeaturePrintObservation) -> [Double] {
        let count = featurePrint.elementCount
        let data = featurePrint.data
        var values: [Double] = []
        values.reserveCapacity(count)
        data.withUnsafeBytes { raw in
            if raw.count == count * MemoryLayout<Float>.size {
                let floats = raw.bindMemory(to: Float.self)
                for value in floats {
                    values.append(Double(value))
                }
            }
        }
        return values
    }
    #endif
}
