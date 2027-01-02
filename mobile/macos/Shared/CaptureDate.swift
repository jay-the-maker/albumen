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

    /// A catalog capture time: YYYY-MM-DDTHH:MM:SS, optionally followed by
    /// Z or +HH:MM.
    ///
    /// The recorded clock digits are kept as written, including times with no
    /// offset and UTC times. The catalog day is the first ten characters of the
    /// same value, so the displayed day matches the catalog day.
    static func parseCatalog(_ raw: String) -> Date? {
        let text = raw.trimmingCharacters(in: .whitespaces)
        guard text.count >= 19 else { return parseExif(text) }
        return parseExif(String(text.prefix(19)))
    }
}

/// The capture time the viewer caption shows.
///
/// The saved library catalog keeps only the capture day, stored as local
/// midnight, so a photo from the library would otherwise read 00:00. When the
/// photo's own date has no time, the time is taken from the sidecar's capture
/// date when it has one, then from a file name that starts with the capture
/// stamp (YYYY-MM-DD-HH-MM-SS). A UTC sidecar time is shown in the device's
/// local zone. When no time is known, only the day is shown.
enum ViewerCaptureStamp {
    static func text(name: String, date: Date?, sidecarDate: String?, calendar: Calendar = .current) -> String {
        if let date, !isLocalMidnight(date, calendar: calendar) {
            return CaptureDate.isoStamp(date)
        }
        if let sidecarDate, let parsed = parseSidecar(sidecarDate) {
            return CaptureDate.isoStamp(parsed)
        }
        if let fromName = fromFileName(name) {
            return fromName
        }
        if let date {
            let parts = calendar.dateComponents([.year, .month, .day], from: date)
            return String(format: "%04d-%02d-%02d", parts.year ?? 0, parts.month ?? 0, parts.day ?? 0)
        }
        return "No date"
    }

    /// The caption for a library photo. Only the saved time-known flag decides
    /// whether the photo's own date includes a time; a known midnight is 00:00.
    static func text(photo: LibraryPhoto, sidecarDate: String?) -> String {
        if photo.timeKnown {
            return photo.stamp
        }
        if let sidecarDate, let parsed = parseSidecar(sidecarDate) {
            return CaptureDate.isoStamp(parsed)
        }
        if let fromName = fromFileName(photo.name) {
            return fromName
        }
        if !photo.day.isEmpty { return photo.day }
        if let date = photo.date { return CaptureDate.isoDay(date) }
        return "No date"
    }

    static func isLocalMidnight(_ date: Date, calendar: Calendar = .current) -> Bool {
        let parts = calendar.dateComponents([.hour, .minute, .second], from: date)
        return parts.hour == 0 && parts.minute == 0 && parts.second == 0
    }

    /// `2027-01-01-09-34-51-IMG_8650.JPG` -> `2027-01-01 09:34`.
    static func fromFileName(_ name: String) -> String? {
        let chars = Array(name)
        guard chars.count >= 19 else { return nil }
        let stamp = chars[0..<19]
        let digits = [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18]
        guard digits.allSatisfy({ stamp[$0].isNumber }) else { return nil }
        guard stamp[4] == "-", stamp[7] == "-", stamp[10] == "-", stamp[13] == "-", stamp[16] == "-" else { return nil }
        if chars.count > 19, chars[19] != "-", chars[19] != "_", chars[19] != " " { return nil }
        let hour = Int(String(stamp[11...12])) ?? 99
        let minute = Int(String(stamp[14...15])) ?? 99
        guard hour < 24, minute < 60 else { return nil }
        return String(stamp[0...9]) + " " + String(stamp[11...12]) + ":" + String(stamp[14...15])
    }

    static func parseSidecar(_ text: String) -> Date? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if let seconds = Double(trimmed), seconds > 100_000_000 {
            return Date(timeIntervalSince1970: seconds)
        }
        let iso = ISO8601DateFormatter()
        iso.formatOptions = [.withInternetDateTime]
        if let date = iso.date(from: trimmed) { return date }
        let formats = ["yyyy-MM-dd'T'HH:mm:ss", "yyyy-MM-dd HH:mm:ss", "yyyy:MM:dd HH:mm:ss"]
        for format in formats {
            let f = DateFormatter()
            f.locale = Locale(identifier: "en_US_POSIX")
            f.timeZone = TimeZone.current
            f.dateFormat = format
            if let date = f.date(from: trimmed) {
                if isLocalMidnight(date) { return nil }
                return date
            }
        }
        return nil
    }
}
