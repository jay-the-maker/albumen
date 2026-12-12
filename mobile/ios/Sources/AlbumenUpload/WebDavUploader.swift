// SPDX-License-Identifier: Apache-2.0

import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// PUT an original at `albumen-receive`. The camera-roll asset is not this type's concern.
public struct WebDavUploader: Sendable {
    public let endpoint: URL
    public let user: String
    public let password: String

    public init(endpoint: URL, user: String, password: String) {
        self.endpoint = endpoint
        self.user = user
        self.password = password
    }

    /// Build an uploader from the password stored in the Keychain.
    public static func fromKeychain(endpoint: URL, user: String) throws -> WebDavUploader {
        guard let password = try ReceiverPassword.read() else {
            throw UploadFailure.missingPassword
        }
        return WebDavUploader(endpoint: endpoint, user: user, password: password)
    }

    public func putOriginal(
        filename: String,
        file: URL,
        destination: DestinationRequestHeaders? = nil
    ) async throws -> UploadVerdict {
        let reply = try await putToDestination(filename: filename, file: file, destination: destination)
        return UploadCheck.verdict(
            clientSha256: reply.localSha256,
            status: reply.httpStatus,
            serverSha256: reply.serverSha256.isEmpty ? nil : reply.serverSha256
        )
    }

    /// PUT one original. The file counts only when `X-Albumen-Sha256` matches the local digest.
    public func putToDestination(
        filename: String,
        file: URL,
        destination: DestinationRequestHeaders? = nil,
        session: URLSession? = nil
    ) async throws -> DestinationServerReply {
        let name = try StoredName.require(filename)
        let client = try Sha256File.hex(file)
        var request = URLRequest(url: endpoint.appendingPathComponent(name))
        request.httpMethod = "PUT"
        let token = Data("\(user):\(password)".utf8).base64EncodedString()
        request.setValue("Basic \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/octet-stream", forHTTPHeaderField: "Content-Type")
        if let modified = try file.resourceValues(forKeys: [.contentModificationDateKey])
            .contentModificationDate
        {
            request.setValue(
                SourceMtime.headerValue(modificationDate: modified),
                forHTTPHeaderField: "X-Albumen-Mtime"
            )
        }
        destination?.apply(to: &request)
        let created = session == nil
        let session = session ?? URLSession(configuration: .ephemeral, delegate: IgnoreRedirects(), delegateQueue: nil)
        defer {
            if created {
                session.finishTasksAndInvalidate()
            }
        }
        let response: URLResponse
        do {
            (_, response) = try await session.upload(for: request, fromFile: file)
        } catch {
            throw UploadFailure.transport(String(describing: error))
        }
        guard let http = response as? HTTPURLResponse else {
            throw UploadFailure.transport("response was not HTTP")
        }
        return DestinationReplyCheck.interpret(
            clientSha256: client,
            status: http.statusCode,
            result: http.value(forHTTPHeaderField: "X-Albumen-Result"),
            serverSha256: http.value(forHTTPHeaderField: "X-Albumen-Sha256"),
            storedPath: http.value(forHTTPHeaderField: "X-Albumen-Stored-Path")
        )
    }
}

enum SourceMtime {
    /// Unix seconds for `X-Albumen-Mtime`.
    static func headerValue(modificationDate: Date) -> String {
        String(Int(modificationDate.timeIntervalSince1970))
    }
}

private final class IgnoreRedirects: NSObject, URLSessionTaskDelegate {
    func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest
    ) async -> URLRequest? {
        nil
    }
}
