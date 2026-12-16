// SPDX-License-Identifier: Apache-2.0
//
// Read side of the packed thumbnail store (ingest/src/thumbpack.rs) for the
// Mac and phone viewers. It reads only Albumen's data folder: the calendar,
// one slice of one day index, and one ranged block of one day's thumbnail
// pack per screenful. It never opens an original and never builds a
// thumbnail. A missing or damaged record comes back nil and the grid shows a
// placeholder; the core's scrub rebuilds it.
// UNVALIDATED: written on a machine without Xcode; not yet built or run.

import Foundation

struct PackEntry: Hashable {
    var key: Data
    var time: Int64
    var off: [UInt32]
    var len: [UInt32]
}

actor PackThumbnailStore {
    static let entryBytes = 56
    static let indexHeader = 64
    static let recordHeader = 60
    static let calendarRow = 24
    static let undatedDay = Int32.min

    let root: URL
    private(set) var days: [Int32] = []
    private var counts: [UInt32] = []
    private var cumulative: [UInt64] = []

    init(root: URL) { self.root = root }

    /// Loads calendar.bin (24 bytes per day with photos, not per photo).
    func open() throws {
        let data = try Data(contentsOf: root.appendingPathComponent("calendar.bin"), options: .alwaysMapped)
        guard data.count >= 8, data.prefix(8) == Data("ALBCAL02".utf8), (data.count - 8) % Self.calendarRow == 0 else {
            throw CocoaError(.fileReadCorruptFile)
        }
        days = []; counts = []; cumulative = []
        var p = 8
        while p + Self.calendarRow <= data.count {
            days.append(data.le(Int32.self, at: p))
            counts.append(data.le(UInt32.self, at: p + 4))
            cumulative.append(data.le(UInt64.self, at: p + 8))
            p += Self.calendarRow
        }
    }

    var total: UInt64 { (cumulative.last ?? 0) + UInt64(counts.last ?? 0) }

    /// Same mapping as crate::day_layout: YYYY/YYYY-MM-DD.<ext> or _undated.<ext>.
    nonisolated func file(_ kind: String, _ ext: String, day: Int32) -> URL {
        let base = root.appendingPathComponent(kind)
        if day == Self.undatedDay { return base.appendingPathComponent("_undated.\(ext)") }
        let (y, m, d) = civil(fromDays: Int64(day))
        let year = String(format: "%04d", y)
        return base.appendingPathComponent(year).appendingPathComponent(String(format: "%04d-%02d-%02d.%@", y, m, d, ext))
    }

    func position(ofDay day: Int32) -> UInt64 {
        var lo = 0, hi = days.count
        while lo < hi { let mid = (lo + hi) / 2; if days[mid] < day { lo = mid + 1 } else { hi = mid } }
        return lo == days.count ? total : cumulative[lo]
    }

    /// Entries for n cells from library position pos, grouped by day.
    func screen(at pos: UInt64, count n: Int) throws -> [(day: Int32, entries: [PackEntry])] {
        var out: [(Int32, [PackEntry])] = []
        var lo = 0, hi = cumulative.count
        while lo < hi { let mid = (lo + hi) / 2; if cumulative[mid] <= pos { lo = mid + 1 } else { hi = mid } }
        var i = max(lo - 1, 0)
        var skip = pos &- (cumulative.isEmpty ? 0 : cumulative[i])
        var want = UInt64(n)
        while want > 0 && i < days.count {
            let take = min(UInt64(counts[i]) > skip ? UInt64(counts[i]) - skip : 0, want)
            if take > 0 {
                let bytes = try readAt(file("index", "idx", day: days[i]), offset: UInt64(Self.indexHeader) + skip * UInt64(Self.entryBytes), length: Int(take) * Self.entryBytes)
                var entries: [PackEntry] = []
                var p = 0
                while p + Self.entryBytes <= bytes.count {
                    entries.append(PackEntry(
                        key: bytes.subdata(in: p..<p + 32),
                        time: bytes.le(Int64.self, at: p + 32),
                        off: [bytes.le(UInt32.self, at: p + 40), bytes.le(UInt32.self, at: p + 44)],
                        len: [bytes.le(UInt32.self, at: p + 48), bytes.le(UInt32.self, at: p + 52)]))
                    p += Self.entryBytes
                }
                out.append((days[i], entries))
                want -= take
            }
            skip = 0
            i += 1
        }
        return out
    }

    /// One ranged read per day; each record checked. Level 1 is the grid
    /// thumbnail, level 0 the average color.
    func load(day: Int32, entries: [PackEntry], level: Int = 1) -> [Data?] {
        let live = entries.filter { $0.len[level] > 0 }
        guard let lo = live.map({ UInt64($0.off[level]) }).min(),
              let hi = live.map({ UInt64($0.off[level]) + UInt64(Self.recordHeader) + UInt64($0.len[level]) }).max(),
              let block = try? readAt(file(level == 0 ? "colors" : "thumbs", "pack", day: day), offset: lo, length: Int(hi - lo))
        else { return entries.map { _ in nil } }
        return entries.map { e in
            guard e.len[level] > 0 else { return nil }
            let s = Int(UInt64(e.off[level]) - lo)
            return Self.verify(block.subdata(in: s..<s + Self.recordHeader + Int(e.len[level])), level: UInt8(level), key: e.key)
        }
    }

    static func verify(_ rec: Data, level: UInt8, key: Data) -> Data? {
        guard rec.count >= recordHeader, rec.prefix(4) == Data("ALR1".utf8),
              rec[rec.startIndex + 4] == level, rec.subdata(in: 5..<8) == Data([0, 0, 0]),
              rec.subdata(in: 8..<40) == key else { return nil }
        let n = Int(rec.le(UInt32.self, at: 48))
        guard rec.count == recordHeader + n else { return nil }
        var h = Sha256()
        h.update(Data([level]))
        h.update(key)
        h.update(rec.subdata(in: 40..<48))
        let payload = rec.subdata(in: recordHeader..<recordHeader + n)
        h.update(payload)
        let sum = rec.subdata(in: 52..<60).map { String(format: "%02x", $0) }.joined()
        return h.hex().hasPrefix(sum) ? payload : nil
    }

    private nonisolated func readAt(_ url: URL, offset: UInt64, length: Int) throws -> Data {
        let fh = try FileHandle(forReadingFrom: url)
        defer { try? fh.close() }
        try fh.seek(toOffset: offset)
        guard let d = try fh.read(upToCount: length), d.count == length else { throw CocoaError(.fileReadCorruptFile) }
        return d
    }
}

func civil(fromDays z0: Int64) -> (Int64, Int64, Int64) {
    let z = z0 + 719_468
    let era = (z >= 0 ? z : z - 146_096) / 146_097
    let doe = z - era * 146_097
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100)
    let mp = (5 * doy + 2) / 153
    let d = doy - (153 * mp + 2) / 5 + 1
    let m = mp < 10 ? mp + 3 : mp - 9
    return (yoe + era * 400 + (m <= 2 ? 1 : 0), m, d)
}

extension Data {
    func le<T: FixedWidthInteger>(_: T.Type, at offset: Int) -> T {
        var v: T = 0
        withUnsafeMutableBytes(of: &v) { dst in
            self.copyBytes(to: dst, from: (startIndex + offset)..<(startIndex + offset + MemoryLayout<T>.size))
        }
        return T(littleEndian: v)
    }
}
