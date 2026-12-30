// SPDX-License-Identifier: Apache-2.0
import Foundation

/// The app version and build, read from the bundle, so a tester can tell
/// which build is installed.
public enum AppVersionText {
    public static func line(info: [String: Any]?) -> String {
        let version = trimmedString(from: info, forKey: "CFBundleShortVersionString")
        let build = trimmedString(from: info, forKey: "CFBundleVersion")

        switch (version, build) {
        case let (v?, b?) where !v.isEmpty && !b.isEmpty:
            return "Version \(v) (\(b))"
        case let (v?, _) where !v.isEmpty:
            return "Version \(v)"
        case let (_, b?) where !b.isEmpty:
            return "Build \(b)"
        default:
            return "Version unavailable"
        }
    }

    public static func accessibilityLabel(info: [String: Any]?) -> String {
        let version = trimmedString(from: info, forKey: "CFBundleShortVersionString")
        let build = trimmedString(from: info, forKey: "CFBundleVersion")

        switch (version, build) {
        case let (v?, b?) where !v.isEmpty && !b.isEmpty:
            return "App version \(v), build \(b)"
        case let (v?, _) where !v.isEmpty:
            return "App version \(v)"
        case let (_, b?) where !b.isEmpty:
            return "App build \(b)"
        default:
            return "App version unavailable"
        }
    }

    private static func trimmedString(from dict: [String: Any]?, forKey key: String) -> String? {
        guard let value = dict?[key] as? String else { return nil }
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }
}
