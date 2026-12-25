// SPDX-License-Identifier: Apache-2.0

import CoreGraphics
import Foundation
import ImageIO

/// A crop, rotation, or orientation read from an AAE or XMP sidecar.
/// Pixel coordinates use a top-left origin, the same layout as the bitmap's first row.
struct DevelopCrop: Equatable, Sendable {
    var x: Double
    var y: Double
    var width: Double
    var height: Double
    /// True when `x`, `y`, `width`, and `height` are fractions of the image.
    var normalized: Bool

    var isFullFrame: Bool {
        guard normalized else { return false }
        return x <= 0.01 && y <= 0.01 && width >= 0.99 && height >= 0.99
    }
}

struct DevelopAdjustments: Equatable, Sendable {
    var orientation: Int?
    /// Clockwise degrees applied after orientation and before the crop.
    var rotationDegrees: Double = 0
    var crop: DevelopCrop?

    var reproducible: Bool {
        if let orientation, (2...8).contains(orientation) { return true }
        if abs(rotationDegrees) > 0.05 { return true }
        if let crop, !crop.isFullFrame, crop.width > 0, crop.height > 0 { return true }
        return false
    }

    static func combining(_ sidecars: [SidecarFile]) -> DevelopAdjustments {
        var merged = DevelopAdjustments()
        for sidecar in sidecars where sidecar.kind == "xmp" {
            merged.fill(from: fromXMP(sidecar.preview))
        }
        for sidecar in sidecars where sidecar.kind == "aae" {
            merged.overlay(from: fromAAE(sidecar.preview))
        }
        return merged
    }

    /// Digest of the AAE and XMP bytes the render was built from.
    static func digest(of sidecars: [SidecarFile]) -> String {
        let parts = sidecars
            .filter { $0.kind == "aae" || $0.kind == "xmp" }
            .map { "\($0.kind):\($0.sha256)" }
        return Sha256Hasher.hex(Data(parts.joined(separator: "\n").utf8))
    }

    private mutating func fill(from other: DevelopAdjustments) {
        if orientation == nil { orientation = other.orientation }
        if abs(rotationDegrees) <= 0.05 { rotationDegrees = other.rotationDegrees }
        if crop == nil { crop = other.crop }
    }

    private mutating func overlay(from other: DevelopAdjustments?) {
        guard let other else { return }
        if other.orientation != nil { orientation = other.orientation }
        if abs(other.rotationDegrees) > 0.05 { rotationDegrees = other.rotationDegrees }
        if other.crop != nil { crop = other.crop }
    }

    private static func fromXMP(_ text: String) -> DevelopAdjustments {
        var result = DevelopAdjustments()
        if let raw = xmpText(text, local: "Orientation"), let value = Int(raw), (1...8).contains(value) {
            result.orientation = value
        }
        if let angle = xmpText(text, local: "CropAngle").flatMap(Double.init) {
            result.rotationDegrees = angle
        }
        let hasCrop = xmpText(text, local: "HasCrop").map { $0 != "false" && $0 != "0" } ?? true
        if hasCrop,
           let left = xmpText(text, local: "CropLeft").flatMap(Double.init),
           let top = xmpText(text, local: "CropTop").flatMap(Double.init),
           let right = xmpText(text, local: "CropRight").flatMap(Double.init),
           let bottom = xmpText(text, local: "CropBottom").flatMap(Double.init),
           right > left, bottom > top
        {
            let pixels = right > 1.5 || bottom > 1.5
            result.crop = DevelopCrop(
                x: left,
                y: top,
                width: right - left,
                height: bottom - top,
                normalized: !pixels
            )
        }
        return result
    }

    private static func fromAAE(_ text: String) -> DevelopAdjustments? {
        guard let data = text.data(using: .utf8),
              let root = try? PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any]
        else { return nil }
        guard let rows = root["adjustments"] as? [Any] else { return DevelopAdjustments() }
        var result = DevelopAdjustments()
        for row in rows {
            guard let item = row as? [String: Any] else { continue }
            let identifier = (item["identifier"] as? String ?? "").lowercased()
            let settings = item["settings"] as? [String: Any] ?? [:]
            if identifier.contains("orientation") {
                if let value = intValue(settings["inputOrientation"] ?? settings["orientation"]),
                   (1...8).contains(value)
                {
                    result.orientation = value
                }
            }
            if identifier.contains("crop") || identifier.contains("straighten") {
                if let crop = crop(from: settings) {
                    result.crop = crop
                }
                if let degrees = angleDegrees(settings) {
                    result.rotationDegrees = degrees
                }
            }
        }
        return result
    }

    private static func crop(from settings: [String: Any]) -> DevelopCrop? {
        if let rect = numberList(settings["cropRect"] ?? settings["inputRect"]), rect.count >= 4 {
            let width = rect[2]
            let height = rect[3]
            guard width > 0, height > 0 else { return nil }
            let pixels = width > 1.5 || height > 1.5
            return DevelopCrop(x: rect[0], y: rect[1], width: width, height: height, normalized: !pixels)
        }
        guard let x = doubleValue(settings["xOrigin"] ?? settings["x"]),
              let y = doubleValue(settings["yOrigin"] ?? settings["y"]),
              let width = doubleValue(settings["width"]),
              let height = doubleValue(settings["height"]),
              width > 0, height > 0
        else { return nil }
        let pixels = width > 1.5 || height > 1.5
        return DevelopCrop(x: x, y: y, width: width, height: height, normalized: !pixels)
    }

    /// Apple stores straighten angles in radians. A value past a full circle is degrees.
    private static func angleDegrees(_ settings: [String: Any]) -> Double? {
        let raw = doubleValue(settings["straightenAngle"] ?? settings["inputAngle"] ?? settings["angle"])
        guard let raw, raw.isFinite, abs(raw) > 0.000_000_1 else { return nil }
        if abs(raw) <= (.pi * 2) + 0.001 {
            return raw * 180 / .pi
        }
        return raw
    }

    private static func xmpText(_ xml: String, local: String) -> String? {
        if let attribute = attributeValue(xml, local: local) { return attribute }
        return elementValue(xml, local: local)
    }

    private static func attributeValue(_ xml: String, local: String) -> String? {
        var rest = xml[...]
        let needle = local
        while let range = rest.range(of: needle) {
            let before = range.lowerBound > rest.startIndex ? rest[rest.index(before: range.lowerBound)] : " "
            let afterIndex = range.upperBound
            guard afterIndex < rest.endIndex else { return nil }
            let after = rest[afterIndex]
            let nameBoundary = !before.isLetter && !before.isNumber && before != "_"
            if nameBoundary, after == "=" || after.isWhitespace {
                var cursor = afterIndex
                while cursor < rest.endIndex, rest[cursor].isWhitespace { cursor = rest.index(after: cursor) }
                guard cursor < rest.endIndex, rest[cursor] == "=" else {
                    rest = rest[range.upperBound...]
                    continue
                }
                cursor = rest.index(after: cursor)
                while cursor < rest.endIndex, rest[cursor].isWhitespace { cursor = rest.index(after: cursor) }
                guard cursor < rest.endIndex else { return nil }
                let quote = rest[cursor]
                guard quote == "\"" || quote == "'" else {
                    rest = rest[range.upperBound...]
                    continue
                }
                let start = rest.index(after: cursor)
                guard let end = rest[start...].firstIndex(of: quote) else { return nil }
                return decode(String(rest[start..<end]))
            }
            rest = rest[range.upperBound...]
        }
        return nil
    }

    private static func elementValue(_ xml: String, local: String) -> String? {
        var rest = xml[...]
        while let open = rest.firstIndex(of: "<") {
            rest = rest[rest.index(after: open)...]
            if rest.hasPrefix("/") || rest.hasPrefix("?") || rest.hasPrefix("!") { continue }
            let head = rest.prefix { !$0.isWhitespace && $0 != ">" && $0 != "/" }
            let tag = String(head)
            let name = tag.split(separator: ":").last.map(String.init) ?? tag
            guard name == local else { continue }
            guard let gt = rest.firstIndex(of: ">") else { return nil }
            if rest[rest.index(before: gt)] == "/" { return nil }
            let start = rest.index(after: gt)
            guard let close = rest[start...].range(of: "</") else { return nil }
            let text = rest[start..<close.lowerBound].trimmingCharacters(in: .whitespacesAndNewlines)
            return text.isEmpty ? nil : decode(String(text))
        }
        return nil
    }

    private static func decode(_ text: String) -> String {
        text.replacingOccurrences(of: "&amp;", with: "&")
            .replacingOccurrences(of: "&quot;", with: "\"")
            .replacingOccurrences(of: "&apos;", with: "'")
    }

    private static func doubleValue(_ value: Any?) -> Double? {
        if value is Bool || value == nil { return nil }
        if let number = value as? Double { return number }
        if let number = value as? NSNumber { return number.doubleValue }
        if let text = value as? String { return Double(text.trimmingCharacters(in: .whitespaces)) }
        return nil
    }

    private static func intValue(_ value: Any?) -> Int? {
        if value is Bool || value == nil { return nil }
        if let number = value as? Int { return number }
        if let number = value as? NSNumber { return number.intValue }
        if let text = value as? String { return Int(text.trimmingCharacters(in: .whitespaces)) }
        return nil
    }

    private static func numberList(_ value: Any?) -> [Double]? {
        guard let rows = value as? [Any] else { return nil }
        var numbers: [Double] = []
        for row in rows {
            guard let number = doubleValue(row) else { return nil }
            numbers.append(number)
        }
        return numbers
    }
}

/// Renders a viewing copy of a crop, rotation, or orientation. The source
/// image is only read. The result is a new bitmap.
enum DevelopRender {
    /// Longest side of a viewing render. The original file stays full size.
    static let viewMaxPixel = 2560

    static func image(
        _ source: CGImage,
        adjustments: DevelopAdjustments,
        maxPixel: Int = viewMaxPixel
    ) -> CGImage? {
        guard var bitmap = Bitmap.make(source, maxPixel: max(maxPixel, 1)) else { return nil }
        if let orientation = adjustments.orientation, orientation != 1 {
            bitmap = bitmap.oriented(orientation)
        }
        if abs(adjustments.rotationDegrees) > 0.05 {
            bitmap = bitmap.rotated(degrees: adjustments.rotationDegrees)
        }
        if let crop = adjustments.crop, !crop.isFullFrame {
            bitmap = bitmap.cropped(crop)
        }
        return bitmap.cgImage()
    }
}

/// Cached viewing renders. Files live under the data folder's `browser/edits`.
enum DevelopCache {
    static func file(dataRoot: URL, photoID: String, digest: String) -> URL {
        let name = Sha256Hasher.hex(Data("\(photoID)\n\(digest)".utf8))
        return dataRoot
            .appendingPathComponent("browser", isDirectory: true)
            .appendingPathComponent("edits", isDirectory: true)
            .appendingPathComponent(name + ".jpg")
    }

    static func read(dataRoot: URL, libraryPath: String, photoID: String, digest: String) -> CGImage? {
        guard fileIsAllowed(dataRoot: dataRoot, libraryPath: libraryPath, photoID: photoID, digest: digest) else {
            return nil
        }
        let url = file(dataRoot: dataRoot, photoID: photoID, digest: digest)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    @discardableResult
    static func write(
        _ image: CGImage,
        dataRoot: URL,
        libraryPath: String,
        photoID: String,
        digest: String
    ) -> URL? {
        guard fileIsAllowed(dataRoot: dataRoot, libraryPath: libraryPath, photoID: photoID, digest: digest) else {
            return nil
        }
        let url = file(dataRoot: dataRoot, photoID: photoID, digest: digest)
        do {
            try FileManager.default.createDirectory(
                at: url.deletingLastPathComponent(),
                withIntermediateDirectories: true
            )
        } catch {
            return nil
        }
        guard let stream = CGImageDestinationCreateWithURL(url as CFURL, "public.jpeg" as CFString, 1, nil) else {
            return nil
        }
        CGImageDestinationAddImage(
            stream,
            image,
            [kCGImageDestinationLossyCompressionQuality: 0.86] as CFDictionary
        )
        guard CGImageDestinationFinalize(stream) else { return nil }
        return url
    }

    private static func fileIsAllowed(dataRoot: URL, libraryPath: String, photoID: String, digest: String) -> Bool {
        if !libraryPath.isEmpty {
            let library = URL(fileURLWithPath: libraryPath, isDirectory: true)
            if AlbumenDataFolder.isInside(library: library, data: dataRoot) {
                return false
            }
        }
        let url = file(dataRoot: dataRoot, photoID: photoID, digest: digest)
        let root = LibraryIdentity.canonical(dataRoot.path)
        let dest = LibraryIdentity.canonical(url.path)
        let prefix = root.hasSuffix("/") ? root : root + "/"
        return dest.hasPrefix(prefix)
    }
}

final class DevelopImageBox: @unchecked Sendable {
    let image: CGImage
    init(_ image: CGImage) { self.image = image }
}

/// Pixels with the first row at the top, matching `CGImage` data from a provider.
private struct Bitmap {
    var width: Int
    var height: Int
    var rgba: [UInt8]

    static func make(_ image: CGImage, maxPixel: Int) -> Bitmap? {
        let long = max(image.width, image.height)
        let scale = long > maxPixel ? Double(maxPixel) / Double(long) : 1
        let width = max(Int((Double(image.width) * scale).rounded()), 1)
        let height = max(Int((Double(image.height) * scale).rounded()), 1)
        if width == image.width, height == image.height, let copied = copy(image) {
            return copied
        }
        return draw(image, width: width, height: height)
    }

    func cgImage() -> CGImage? {
        guard width > 0, height > 0, rgba.count >= width * height * 4 else { return nil }
        guard let provider = CGDataProvider(data: Data(rgba) as CFData) else { return nil }
        return CGImage(
            width: width,
            height: height,
            bitsPerComponent: 8,
            bitsPerPixel: 32,
            bytesPerRow: width * 4,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
            provider: provider,
            decode: nil,
            shouldInterpolate: true,
            intent: .defaultIntent
        )
    }

    func oriented(_ orientation: Int) -> Bitmap {
        switch orientation {
        case 2: return mirroredHorizontally()
        case 3: return rotated180()
        case 4: return mirroredVertically()
        case 5: return mirroredHorizontally().rotated90CCW()
        case 6: return rotated90CW()
        case 7: return mirroredHorizontally().rotated90CW()
        case 8: return rotated90CCW()
        default: return self
        }
    }

    func rotated(degrees: Double) -> Bitmap {
        var turns = Int(degrees / 90)
        let remainder = degrees - Double(turns) * 90
        if abs(remainder) > 0.05 {
            return rotatedArbitrary(degrees: degrees)
        }
        turns %= 4
        if turns < 0 { turns += 4 }
        switch turns {
        case 1: return rotated90CW()
        case 2: return rotated180()
        case 3: return rotated90CCW()
        default: return self
        }
    }

    func cropped(_ crop: DevelopCrop) -> Bitmap {
        let originX: Double
        let originY: Double
        let cropW: Double
        let cropH: Double
        if crop.normalized {
            originX = crop.x * Double(width)
            originY = crop.y * Double(height)
            cropW = crop.width * Double(width)
            cropH = crop.height * Double(height)
        } else {
            originX = crop.x
            originY = crop.y
            cropW = crop.width
            cropH = crop.height
        }
        var x = Int(originX.rounded(.down))
        var y = Int(originY.rounded(.down))
        var w = Int(cropW.rounded())
        var h = Int(cropH.rounded())
        if x < 0 { w += x; x = 0 }
        if y < 0 { h += y; y = 0 }
        if x + w > width { w = width - x }
        if y + h > height { h = height - y }
        guard w > 0, h > 0 else { return self }
        var out = [UInt8](repeating: 0, count: w * h * 4)
        for row in 0..<h {
            let source = ((y + row) * width + x) * 4
            let dest = row * w * 4
            out.replaceSubrange(dest..<(dest + w * 4), with: rgba[source..<(source + w * 4)])
        }
        return Bitmap(width: w, height: h, rgba: out)
    }

    private func rotated90CW() -> Bitmap {
        let newW = height
        let newH = width
        var out = [UInt8](repeating: 0, count: newW * newH * 4)
        for y in 0..<height {
            for x in 0..<width {
                let nx = height - 1 - y
                let ny = x
                copy(x, y, to: nx, ny, width: newW, buffer: &out)
            }
        }
        return Bitmap(width: newW, height: newH, rgba: out)
    }

    private func rotated90CCW() -> Bitmap {
        let newW = height
        let newH = width
        var out = [UInt8](repeating: 0, count: newW * newH * 4)
        for y in 0..<height {
            for x in 0..<width {
                let nx = y
                let ny = width - 1 - x
                copy(x, y, to: nx, ny, width: newW, buffer: &out)
            }
        }
        return Bitmap(width: newW, height: newH, rgba: out)
    }

    private func rotated180() -> Bitmap {
        var out = [UInt8](repeating: 0, count: rgba.count)
        for y in 0..<height {
            for x in 0..<width {
                copy(x, y, to: width - 1 - x, y: height - 1 - y, width: width, buffer: &out)
            }
        }
        return Bitmap(width: width, height: height, rgba: out)
    }

    private func mirroredHorizontally() -> Bitmap {
        var out = [UInt8](repeating: 0, count: rgba.count)
        for y in 0..<height {
            for x in 0..<width {
                copy(x, y, to: width - 1 - x, y: y, width: width, buffer: &out)
            }
        }
        return Bitmap(width: width, height: height, rgba: out)
    }

    private func mirroredVertically() -> Bitmap {
        var out = [UInt8](repeating: 0, count: rgba.count)
        for y in 0..<height {
            for x in 0..<width {
                copy(x, y, to: x, y: height - 1 - y, width: width, buffer: &out)
            }
        }
        return Bitmap(width: width, height: height, rgba: out)
    }

    private func rotatedArbitrary(degrees: Double) -> Bitmap {
        let radians = degrees * .pi / 180
        let cosine = cos(radians)
        let sine = sin(radians)
        let newW = max(Int(ceil(abs(Double(width) * cosine) + abs(Double(height) * sine))), 1)
        let newH = max(Int(ceil(abs(Double(width) * sine) + abs(Double(height) * cosine))), 1)
        var out = [UInt8](repeating: 0, count: newW * newH * 4)
        let centerX = Double(width - 1) / 2
        let centerY = Double(height - 1) / 2
        let newCenterX = Double(newW - 1) / 2
        let newCenterY = Double(newH - 1) / 2
        for y in 0..<newH {
            for x in 0..<newW {
                let dx = Double(x) - newCenterX
                let dy = Double(y) - newCenterY
                let sourceX = Int((centerX + dx * cosine + dy * sine).rounded())
                let sourceY = Int((centerY - dx * sine + dy * cosine).rounded())
                guard sourceX >= 0, sourceY >= 0, sourceX < width, sourceY < height else { continue }
                copy(sourceX, sourceY, to: x, y: y, width: newW, buffer: &out)
            }
        }
        return Bitmap(width: newW, height: newH, rgba: out)
    }

    private func copy(_ x: Int, _ y: Int, to nx: Int, _ ny: Int, width destWidth: Int, buffer: inout [UInt8]) {
        copy(x, y, to: nx, y: ny, width: destWidth, buffer: &buffer)
    }

    private func copy(_ x: Int, _ y: Int, to nx: Int, y ny: Int, width destWidth: Int, buffer: inout [UInt8]) {
        let source = (y * width + x) * 4
        let dest = (ny * destWidth + nx) * 4
        buffer[dest] = rgba[source]
        buffer[dest + 1] = rgba[source + 1]
        buffer[dest + 2] = rgba[source + 2]
        buffer[dest + 3] = rgba[source + 3]
    }

    private static func copy(_ image: CGImage) -> Bitmap? {
        guard image.width > 0, image.height > 0,
              image.bitsPerPixel == 32,
              image.bitsPerComponent == 8,
              image.bytesPerRow >= image.width * 4,
              let data = image.dataProvider?.data
        else { return nil }
        let length = CFDataGetLength(data)
        guard length >= image.bytesPerRow * image.height, let pointer = CFDataGetBytePtr(data) else {
            return nil
        }
        var rgba = [UInt8](repeating: 0, count: image.width * image.height * 4)
        for y in 0..<image.height {
            let row = y * image.bytesPerRow
            let dest = y * image.width * 4
            for offset in 0..<(image.width * 4) {
                rgba[dest + offset] = pointer[row + offset]
            }
        }
        return Bitmap(width: image.width, height: image.height, rgba: rgba)
    }

    /// Scales into a buffer whose first row is the top, matching `copy`.
    /// The context origin is the bottom left, and drawing the image upright
    /// puts its top row in the first bytes. A vertical flip would turn the
    /// preview upside down.
    private static func draw(_ image: CGImage, width: Int, height: Int) -> Bitmap? {
        guard width > 0, height > 0 else { return nil }
        var rgba = [UInt8](repeating: 0, count: width * height * 4)
        let drew = rgba.withUnsafeMutableBytes { raw -> Bool in
            guard let base = raw.baseAddress,
                  let context = CGContext(
                    data: base,
                    width: width,
                    height: height,
                    bitsPerComponent: 8,
                    bytesPerRow: width * 4,
                    space: CGColorSpaceCreateDeviceRGB(),
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
                  )
            else { return false }
            context.interpolationQuality = .none
            context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        guard drew else { return nil }
        return Bitmap(width: width, height: height, rgba: rgba)
    }
}
