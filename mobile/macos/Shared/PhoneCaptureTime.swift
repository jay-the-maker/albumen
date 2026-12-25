// SPDX-License-Identifier: Apache-2.0

import Foundation

/// The capture time a phone sends with each original it backs up.
///
/// The value is the photo library's creation date for the asset, written as
/// ISO 8601 with the phone's UTC offset, so the archive can file a photo that
/// carries no EXIF or QuickTime date in the day it was taken.
enum PhoneCaptureTime {
    static let headerField = "X-Albumen-Capture-Time"

    static func headerValue(for date: Date?, timeZone: TimeZone = .current) -> String? {
        guard let date else { return nil }
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime]
        formatter.timeZone = timeZone
        return formatter.string(from: date)
    }
}
