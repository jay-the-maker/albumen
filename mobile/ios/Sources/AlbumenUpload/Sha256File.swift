// SPDX-License-Identifier: Apache-2.0

#if canImport(CryptoKit)
import CryptoKit
#endif
import Foundation

public enum Sha256File {
    /// Stream SHA-256. The file is not loaded whole.
    public static func hex(_ url: URL) throws -> String {
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }
        #if canImport(CryptoKit)
        var hasher = SHA256()
        while true {
            let chunk = try handle.read(upToCount: 1024 * 1024) ?? Data()
            if chunk.isEmpty {
                break
            }
            hasher.update(data: chunk)
        }
        return hasher.finalize().map { byte in
            let text = String(byte, radix: 16)
            return text.count == 1 ? "0" + text : text
        }.joined()
        #else
        var data = Data()
        while true {
            let chunk = try handle.read(upToCount: 1024 * 1024) ?? Data()
            if chunk.isEmpty {
                break
            }
            data.append(chunk)
        }
        return Sha256Bytes.hex(data)
        #endif
    }
}
