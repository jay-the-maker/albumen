// SPDX-License-Identifier: Apache-2.0

import Foundation

/// Capture dates as ISO 8601 text. The digits in an EXIF timestamp are kept
/// as written. A file date is shown in the local calendar.
enum CaptureDate {
    static func parseExif(_ raw: String) -> Date? {
        let text = raw.count >= 19 ? String(raw.prefix(19)) : raw
        let parts = text.split { $0 == ":" || $0 == "-" || $0 == " " || $0 == "T" }
        guard parts.count >= 6,
              let year = Int(parts[0]), year > 0,
              let month = Int(parts[1]), let day = Int(parts[2]),
              let hour = Int(parts[3]), let minute = Int(parts[4]),
              let second = Int(parts[5])
        else { return nil }
        var components = DateComponents()
        components.calendar = Calendar(identifier: .gregorian)
        components.timeZone = TimeZone.current
        components.year = year
        components.month = month
        components.day = day
        components.hour = hour
        components.minute = minute
        components.second = second
        return components.date
    }

    static func isoDay(_ date: Date) -> String {
        let parts = Calendar.current.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d-%02d-%02d", parts.year ?? 0, parts.month ?? 0, parts.day ?? 0)
    }

    static func isoStamp(_ date: Date) -> String {
        let parts = Calendar.current.dateComponents([.year, .month, .day, .hour, .minute], from: date)
        return String(
            format: "%04d-%02d-%02d %02d:%02d",
            parts.year ?? 0,
            parts.month ?? 0,
            parts.day ?? 0,
            parts.hour ?? 0,
            parts.minute ?? 0
        )
    }
}
