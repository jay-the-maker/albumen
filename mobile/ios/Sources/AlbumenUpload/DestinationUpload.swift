// SPDX-License-Identifier: Apache-2.0

import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// Headers for a PUT that lands in a chosen import destination.
public struct DestinationRequestHeaders: Equatable, Sendable {
    public var destinationId: String
    public var itemId: String?
    public var device: String?
    public var captureDay: String?

    public init(
        destinationId: String,
        itemId: String? = nil,
        device: String? = nil,
        captureDay: String? = nil
    ) {
        self.destinationId = destinationId
        self.itemId = itemId
        self.device = device
        self.captureDay = captureDay
    }

    public func apply(to request: inout URLRequest) {
        request.setValue(destinationId, forHTTPHeaderField: "X-Albumen-Destination")
        if let itemId, !itemId.isEmpty {
            request.setValue(itemId, forHTTPHeaderField: "X-Albumen-Item-Id")
        }
        if let device, !device.isEmpty {
            request.setValue(device, forHTTPHeaderField: "X-Albumen-Device")
        }
        if let captureDay, CaptureDayHint.isDay(captureDay) {
            request.setValue(captureDay, forHTTPHeaderField: "X-Albumen-Capture-Day")
        }
    }
}

public enum CaptureDayHint {
    public static func day(_ date: Date, timeZone: TimeZone = .current) -> String {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
        let parts = calendar.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d-%02d-%02d", parts.year ?? 0, parts.month ?? 0, parts.day ?? 0)
    }

    public static func isDay(_ text: String) -> Bool {
        let bytes = Array(text.utf8)
        guard bytes.count == 10, bytes[4] == UInt8(ascii: "-"), bytes[7] == UInt8(ascii: "-") else {
            return false
        }
        return bytes.enumerated().allSatisfy { index, byte in
            index == 4 || index == 7 || (byte >= UInt8(ascii: "0") && byte <= UInt8(ascii: "9"))
        }
    }
}

/// What the receiver said about one uploaded original, after the local SHA-256 check.
public struct DestinationServerReply: Equatable, Sendable {
    public let httpStatus: Int
    public let result: ImportFileResult
    public let localSha256: String
    public let serverSha256: String
    public let storedPath: String
    public let verified: Bool
    public let reason: String

    public init(
        httpStatus: Int,
        result: ImportFileResult,
        localSha256: String,
        serverSha256: String,
        storedPath: String,
        verified: Bool,
        reason: String
    ) {
        self.httpStatus = httpStatus
        self.result = result
        self.localSha256 = localSha256
        self.serverSha256 = serverSha256
        self.storedPath = storedPath
        self.verified = verified
        self.reason = reason
    }
}

public enum DestinationReplyCheck {
    /// Count the file only when the server digest is the digest of the bytes that were sent.
    public static func interpret(
        clientSha256: String,
        status: Int,
        result: String?,
        serverSha256: String?,
        storedPath: String?
    ) -> DestinationServerReply {
        let client = clientSha256.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let server = serverSha256?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() ?? ""
        let path = storedPath?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let headerResult = result?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() ?? ""
        if status == 404 {
            return DestinationServerReply(
                httpStatus: status,
                result: .failed,
                localSha256: client,
                serverSha256: server,
                storedPath: path,
                verified: false,
                reason: "The receiver does not have that destination."
            )
        }
        if status == 503 {
            return DestinationServerReply(
                httpStatus: status,
                result: .failed,
                localSha256: client,
                serverSha256: server,
                storedPath: path,
                verified: false,
                reason: unavailableReason(headerResult)
            )
        }
        let accepted = status == 200 || status == 201 || status == 409
        if !accepted {
            return DestinationServerReply(
                httpStatus: status,
                result: .failed,
                localSha256: client,
                serverSha256: server,
                storedPath: path,
                verified: false,
                reason: "The receiver refused the file (\(status))."
            )
        }
        if server.isEmpty {
            return DestinationServerReply(
                httpStatus: status,
                result: .failed,
                localSha256: client,
                serverSha256: "",
                storedPath: path,
                verified: false,
                reason: "The receiver did not return X-Albumen-Sha256."
            )
        }
        if client != server {
            return DestinationServerReply(
                httpStatus: status,
                result: .failed,
                localSha256: client,
                serverSha256: server,
                storedPath: path,
                verified: false,
                reason: "SHA-256 mismatch. Sent \(client). Receiver reported \(server)."
            )
        }
        let mapped = mapResult(headerResult, status: status)
        return DestinationServerReply(
            httpStatus: status,
            result: mapped,
            localSha256: client,
            serverSha256: server,
            storedPath: path,
            verified: true,
            reason: ""
        )
    }

    private static func mapResult(_ header: String, status: Int) -> ImportFileResult {
        switch header {
        case "stored": return .stored
        case "already_present": return .alreadyPresent
        case "stored_suffixed": return .storedSuffixed
        case "undated": return .undated
        case "failed": return .failed
        default:
            return status == 409 ? .alreadyPresent : .stored
        }
    }

    private static func unavailableReason(_ header: String) -> String {
        switch header {
        case "offline":
            return "The destination is offline, so the file was not stored."
        case "volume_mismatch":
            return "The destination volume does not match, so the file was not stored."
        case "read_only":
            return "The destination is read only, so the file was not stored."
        case "low_space":
            return "The destination is low on free space, so the file was not stored."
        default:
            return "The destination is not available, so the file was not stored."
        }
    }
}
