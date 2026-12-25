// SPDX-License-Identifier: Apache-2.0

import Foundation

public enum ImportFileResult: String, Codable, Equatable, Sendable {
    case stored
    case alreadyPresent = "already_present"
    case storedSuffixed = "stored_suffixed"
    case undated
    case waitingIcloud = "waiting_icloud"
    case derivativeOnly = "derivative_only"
    case failed
}

public struct ImportFileRecord: Codable, Equatable, Sendable {
    public let phoneFilename: String
    public let storedRelativePath: String
    public let localSha256: String
    public let serverSha256: String
    public let verified: Bool
    public let result: ImportFileResult

    public init(
        phoneFilename: String,
        storedRelativePath: String,
        localSha256: String,
        serverSha256: String,
        verified: Bool,
        result: ImportFileResult
    ) {
        self.phoneFilename = phoneFilename
        self.storedRelativePath = storedRelativePath
        self.localSha256 = localSha256
        self.serverSha256 = serverSha256
        self.verified = verified
        self.result = result
    }

    public init(phoneFilename: String, reply: DestinationServerReply) {
        self.init(
            phoneFilename: phoneFilename,
            storedRelativePath: reply.storedPath,
            localSha256: reply.localSha256,
            serverSha256: reply.serverSha256,
            verified: reply.verified,
            result: reply.result
        )
    }
}

public struct ImportReport: Codable, Equatable, Sendable {
    public let day: String
    public let label: String
    public let undatedFolder: String
    public let files: [ImportFileRecord]

    public init(day: String, label: String, undatedFolder: String, files: [ImportFileRecord]) {
        self.day = day
        self.label = label
        self.undatedFolder = undatedFolder
        self.files = files
    }

    public var summaryText: String {
        ImportReportFormat.summary(self)
    }
}

public enum ImportReportFormat {
    public static func summary(_ report: ImportReport) -> String {
        let files = report.files
        let total = files.count
        let stored = files.filter { $0.result == .stored }.count
        let present = files.filter { $0.result == .alreadyPresent }.count
        let suffixed = files.filter { $0.result == .storedSuffixed }.count
        let undated = files.filter { $0.result == .undated }.count
        let waiting = files.filter { $0.result == .waitingIcloud }.count
        let derivative = files.filter { $0.result == .derivativeOnly }.count
        let failed = files.filter { $0.result == .failed }.count
        let verified = files.filter(\.verified).count
        let expected = files.filter { record in
            record.result != .waitingIcloud && record.result != .derivativeOnly
        }.count
        return """
        Import \(report.day) to "\(report.label)": \(total) items.
        Stored new: \(stored). Already present: \(present). Stored with a suffix: \(suffixed). Undated (to "\(report.undatedFolder)"): \(undated).
        Waiting for iCloud download: \(waiting). Derivative only: \(derivative). Failed: \(failed).
        Fingerprint check: \(verified) of \(expected) files verified by SHA-256.
        """
    }

    public static func csv(_ report: ImportReport) -> String {
        var lines = ["phone_filename,stored_relative_path,local_sha256,server_sha256,verified,result"]
        for file in report.files {
            let row = [
                csvField(file.phoneFilename),
                csvField(file.storedRelativePath),
                csvField(file.localSha256),
                csvField(file.serverSha256),
                file.verified ? "true" : "false",
                file.result.rawValue,
            ].joined(separator: ",")
            lines.append(row)
        }
        return lines.joined(separator: "\n") + "\n"
    }

    public static func json(_ report: ImportReport) throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        return try encoder.encode(report)
    }

    public static func writeCSV(_ report: ImportReport, to url: URL) throws {
        try Data(csv(report).utf8).write(to: url)
    }

    public static func writeJSON(_ report: ImportReport, to url: URL) throws {
        try json(report).write(to: url)
    }

    private static func csvField(_ text: String) -> String {
        if text.contains(",") || text.contains("\"") || text.contains("\n") {
            return "\"" + text.replacingOccurrences(of: "\"", with: "\"\"") + "\""
        }
        return text
    }
}
