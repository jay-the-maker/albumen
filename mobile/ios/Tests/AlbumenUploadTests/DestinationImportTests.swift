// SPDX-License-Identifier: Apache-2.0

import XCTest
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

@testable import AlbumenUpload

final class DestinationImportTests: XCTestCase {
    private let shaABC = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"

    func testDecodesDestinationList() throws {
        let json = """
        {"destinations":[{
          "id":"abc",
          "label":"Camera roll",
          "layout":"{YYYY}/{YYYY-MM-DD}",
          "undated_folder":"unsorted",
          "status":"online",
          "free_bytes":1000,
          "dedup_across_names":false
        },{
          "id":"away",
          "label":"Shelf",
          "layout":"{YYYY}/{YYYY-MM-DD}",
          "undated_folder":"unsorted",
          "status":"read_only",
          "free_bytes":0,
          "dedup_across_names":true
        }]}
        """.data(using: .utf8)!
        let list = try DestinationCatalog.decode(json)
        XCTAssertEqual(list.count, 2)
        XCTAssertEqual(list[0].label, "Camera roll")
        XCTAssertEqual(list[0].undatedFolder, "unsorted")
        XCTAssertEqual(list[0].status, .online)
        XCTAssertEqual(list[0].freeBytes, 1000)
        XCTAssertFalse(list[0].dedupAcrossNames)
        XCTAssertEqual(list[1].status, .readOnly)
        XCTAssertEqual(list[1].status.badge, "Read only")
        XCTAssertEqual(DestinationFreeSpace.text(1_500_000_000), "1.5 GB free")
    }

    func testPickerAllowsOnlineAndRefusesTheOtherStatuses() throws {
        let online = sample(id: "on", status: .online)
        var state = DestinationPickerState(destinations: [online], selectedId: nil)
        XCTAssertEqual(
            state.startGate(),
            .refused("Choose a destination before starting the import.")
        )
        state.selectedId = "missing"
        XCTAssertEqual(
            state.startGate(),
            .refused("The chosen destination is no longer listed, so the import has not started.")
        )
        state.selectedId = online.id
        XCTAssertEqual(state.startGate(), .allowed(online))

        for status in [DestinationLiveStatus.offline, .volumeMismatch, .readOnly, .lowSpace] {
            let blocked = sample(id: "x", status: status)
            let picker = DestinationPickerState(destinations: [blocked], selectedId: blocked.id)
            guard case .refused(let reason) = picker.startGate() else {
                return XCTFail("expected a refusal for \(status)")
            }
            XCTAssertFalse(reason.isEmpty)
            XCTAssertEqual(reason, status.refusal)
        }

        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        try DestinationChoiceStore.save(id: online.id, directory: directory)
        try DestinationChoiceStore.saveCatalog([online], directory: directory)
        XCTAssertEqual(DestinationChoiceStore.load(directory: directory), online.id)
        XCTAssertNil(DestinationChoiceStore.refusal(directory: directory))
        XCTAssertEqual(DestinationChoiceStore.headers(directory: directory)?.destinationId, online.id)
        try DestinationChoiceStore.saveCatalog([sample(id: online.id, status: .offline)], directory: directory)
        XCTAssertEqual(
            DestinationChoiceStore.refusal(directory: directory),
            DestinationLiveStatus.offline.refusal
        )
    }

    func testPreconditions() {
        let online = sample(id: "on", status: .online, freeBytes: 5_000_000_000)
        let ready = ImportPreconditionCheck.evaluate(
            ImportPreconditions(
                photos: .full,
                receiverReachable: true,
                receiverPaired: true,
                destination: DestinationPickerState(destinations: [online], selectedId: online.id),
                phoneFreeBytes: 2_000_000_000,
                phoneScratchMinimum: 500_000_000,
                estimatedPassBytes: 100_000_000
            )
        )
        XCTAssertTrue(ready.ready)
        XCTAssertTrue(ready.blockers.isEmpty)
        XCTAssertTrue(ready.warnings.isEmpty)

        let denied = evaluate(photos: .denied, destination: online)
        XCTAssertFalse(denied.ready)
        XCTAssertTrue(denied.blockers.contains { $0.contains("Photos access is off") })

        let limited = evaluate(photos: .limited, destination: online)
        XCTAssertTrue(limited.blockers.contains { $0.contains("limited") })

        let unreachable = evaluate(photos: .full, reachable: false, destination: online)
        XCTAssertTrue(unreachable.blockers.contains { $0.contains("not reachable") })

        let unpaired = evaluate(photos: .full, paired: false, destination: online)
        XCTAssertTrue(unpaired.blockers.contains { $0.contains("not paired") })

        let offline = sample(id: "off", status: .offline)
        let blocked = evaluate(photos: .full, destination: offline)
        XCTAssertFalse(blocked.ready)
        XCTAssertEqual(blocked.blockers.last, DestinationLiveStatus.offline.refusal)

        let lowDest = evaluate(photos: .full, destination: online, estimated: 9_000_000_000)
        XCTAssertTrue(lowDest.ready)
        XCTAssertTrue(lowDest.warnings.contains { $0.contains("destination has less free space") })

        let lowPhone = evaluate(photos: .full, destination: online, phoneFree: 10, scratchMinimum: 500)
        XCTAssertTrue(lowPhone.ready)
        XCTAssertTrue(lowPhone.warnings.contains { $0.contains("phone has little free space") })
    }

    func testUploadHeadersAndReplies() throws {
        var request = URLRequest(url: URL(string: "http://127.0.0.1/IMG_0001.JPG")!)
        DestinationRequestHeaders(
            destinationId: "dest-1",
            itemId: "item-9",
            device: "iPhone",
            captureDay: "2020-05-20"
        ).apply(to: &request)
        XCTAssertEqual(request.value(forHTTPHeaderField: "X-Albumen-Destination"), "dest-1")
        XCTAssertEqual(request.value(forHTTPHeaderField: "X-Albumen-Item-Id"), "item-9")
        XCTAssertEqual(request.value(forHTTPHeaderField: "X-Albumen-Device"), "iPhone")
        XCTAssertEqual(request.value(forHTTPHeaderField: "X-Albumen-Capture-Day"), "2020-05-20")

        let stored = DestinationReplyCheck.interpret(
            clientSha256: shaABC,
            status: 201,
            result: "stored",
            serverSha256: shaABC.uppercased(),
            storedPath: "2020/2020-05-20/IMG_0001.JPG"
        )
        XCTAssertTrue(stored.verified)
        XCTAssertEqual(stored.result, .stored)
        XCTAssertEqual(stored.storedPath, "2020/2020-05-20/IMG_0001.JPG")

        let present = DestinationReplyCheck.interpret(
            clientSha256: shaABC,
            status: 409,
            result: "already_present",
            serverSha256: shaABC,
            storedPath: "2020/2020-05-20/IMG_0001.JPG"
        )
        XCTAssertTrue(present.verified)
        XCTAssertEqual(present.result, .alreadyPresent)

        let mismatch = DestinationReplyCheck.interpret(
            clientSha256: shaABC,
            status: 201,
            result: "stored",
            serverSha256: String(repeating: "ab", count: 32),
            storedPath: "2020/2020-05-20/IMG_0001.JPG"
        )
        XCTAssertFalse(mismatch.verified)
        XCTAssertEqual(mismatch.result, .failed)
        XCTAssertTrue(mismatch.reason.contains(shaABC))

        let missing = DestinationReplyCheck.interpret(
            clientSha256: shaABC,
            status: 404,
            result: nil,
            serverSha256: nil,
            storedPath: nil
        )
        XCTAssertEqual(missing.httpStatus, 404)
        XCTAssertFalse(missing.verified)

        let full = DestinationReplyCheck.interpret(
            clientSha256: shaABC,
            status: 503,
            result: "low_space",
            serverSha256: nil,
            storedPath: nil
        )
        XCTAssertEqual(full.httpStatus, 503)
        XCTAssertTrue(full.reason.contains("low on free space"))
        XCTAssertEqual(AdjustmentName.published(beside: "IMG_0001.HEIC.adjustment"), "IMG_0001.AAE")
        XCTAssertEqual(AdjustmentName.published(beside: "IMG_0001.aae"), "IMG_0001.AAE")
    }

    func testImportReportSummaryCsvAndJson() throws {
        let report = ImportReport(
            day: "2020-05-20",
            label: "Camera roll",
            undatedFolder: "unsorted",
            files: [
                row("a.jpg", "2020/2020-05-20/a.jpg", shaABC, shaABC, true, .stored),
                row("b.jpg", "2020/2020-05-20/b.jpg", shaABC, shaABC, true, .alreadyPresent),
                row("c.jpg", "2020/2020-05-20/c__2.jpg", shaABC, shaABC, true, .storedSuffixed),
                row("d.jpg", "unsorted/d.jpg", shaABC, shaABC, true, .undated),
                row("e.jpg", "", "", "", false, .waitingIcloud),
                row("f.jpg", "", "", "", false, .derivativeOnly),
                row("g.jpg", "", shaABC, "ff", false, .failed),
            ]
        )
        let text = report.summaryText
        XCTAssertTrue(text.contains("Import 2020-05-20 to \"Camera roll\": 7 items."))
        XCTAssertTrue(text.contains("Stored new: 1. Already present: 1. Stored with a suffix: 1. Undated (to \"unsorted\"): 1."))
        XCTAssertTrue(text.contains("Waiting for iCloud download: 1. Derivative only: 1. Failed: 1."))
        XCTAssertTrue(text.contains("Fingerprint check: 4 of 5 files verified by SHA-256."))
        let csv = ImportReportFormat.csv(report)
        XCTAssertTrue(csv.hasPrefix("phone_filename,stored_relative_path,local_sha256,server_sha256,verified,result\n"))
        XCTAssertTrue(csv.contains("c.jpg,2020/2020-05-20/c__2.jpg"))
        XCTAssertTrue(csv.contains(",stored_suffixed"))
        let data = try ImportReportFormat.json(report)
        let decoded = try JSONDecoder().decode(ImportReport.self, from: data)
        XCTAssertEqual(decoded, report)
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let csvURL = directory.appendingPathComponent("import.csv")
        let jsonURL = directory.appendingPathComponent("import.json")
        try ImportReportFormat.writeCSV(report, to: csvURL)
        try ImportReportFormat.writeJSON(report, to: jsonURL)
        XCTAssertEqual(try String(contentsOf: csvURL, encoding: .utf8), csv)
        XCTAssertEqual(try Data(contentsOf: jsonURL), data)
    }

    func testLoopbackPutVerifiesTheDigest() async throws {
        let server = try LoopbackReceiver()
        let port = try server.start()
        defer { server.stop() }
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try Data("abc".utf8).write(to: file)
        defer { try? FileManager.default.removeItem(at: file) }
        let uploader = WebDavUploader(
            endpoint: URL(string: "http://127.0.0.1:\(port)")!,
            user: "camera",
            password: "roll"
        )
        let stored = try await uploader.putToDestination(
            filename: "IMG_0001.JPG",
            file: file,
            destination: DestinationRequestHeaders(
                destinationId: "dest-1",
                itemId: "item-1",
                device: "iPhone",
                captureDay: "2020-05-20"
            )
        )
        XCTAssertEqual(stored.httpStatus, 201)
        XCTAssertTrue(stored.verified)
        XCTAssertEqual(stored.localSha256, shaABC)
        XCTAssertEqual(stored.serverSha256, shaABC)
        XCTAssertEqual(stored.result, .stored)
        XCTAssertEqual(stored.storedPath, "2020/2020-05-20/IMG_0001.JPG")
        XCTAssertTrue(server.didSeeDestination())

        let mismatch = try await uploader.putToDestination(
            filename: "IMG_MISMATCH.JPG",
            file: file,
            destination: DestinationRequestHeaders(destinationId: "dest-1")
        )
        XCTAssertFalse(mismatch.verified)
        XCTAssertEqual(mismatch.result, .failed)
    }

    private func sample(
        id: String,
        status: DestinationLiveStatus,
        freeBytes: UInt64 = 1000
    ) -> ImportDestinationInfo {
        ImportDestinationInfo(
            id: id,
            label: "Camera roll",
            layout: "{YYYY}/{YYYY-MM-DD}",
            undatedFolder: "unsorted",
            status: status,
            freeBytes: freeBytes,
            dedupAcrossNames: false
        )
    }

    private func evaluate(
        photos: PhotosAccess,
        reachable: Bool = true,
        paired: Bool = true,
        destination: ImportDestinationInfo,
        phoneFree: UInt64 = 2_000_000_000,
        scratchMinimum: UInt64 = 500_000_000,
        estimated: UInt64 = 100
    ) -> PreconditionReport {
        ImportPreconditionCheck.evaluate(
            ImportPreconditions(
                photos: photos,
                receiverReachable: reachable,
                receiverPaired: paired,
                destination: DestinationPickerState(destinations: [destination], selectedId: destination.id),
                phoneFreeBytes: phoneFree,
                phoneScratchMinimum: scratchMinimum,
                estimatedPassBytes: estimated
            )
        )
    }

    private func row(
        _ name: String,
        _ path: String,
        _ local: String,
        _ server: String,
        _ verified: Bool,
        _ result: ImportFileResult
    ) -> ImportFileRecord {
        ImportFileRecord(
            phoneFilename: name,
            storedRelativePath: path,
            localSha256: local,
            serverSha256: server,
            verified: verified,
            result: result
        )
    }
}

/// A one-shot HTTP listener on 127.0.0.1 that answers destination uploads.
final class LoopbackReceiver: @unchecked Sendable {
    private let lock = NSLock()
    private var listenFD: Int32 = -1
    private var stopped = false
    private var sawDestination = false

    func didSeeDestination() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return sawDestination
    }

    func start() throws -> UInt16 {
        #if canImport(Darwin)
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        #else
        let fd = socket(AF_INET, Int32(SOCK_STREAM.rawValue), 0)
        #endif
        if fd < 0 { throw URLError(.cannotConnectToHost) }
        var yes: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, socklen_t(MemoryLayout.size(ofValue: yes)))
        var addr = sockaddr_in()
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = 0
        addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))
        let bound = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { pointer in
                bind(fd, pointer, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        if bound != 0 {
            close(fd)
            throw URLError(.cannotConnectToHost)
        }
        if listen(fd, 8) != 0 {
            close(fd)
            throw URLError(.cannotConnectToHost)
        }
        var boundAddr = sockaddr_in()
        var length = socklen_t(MemoryLayout<sockaddr_in>.size)
        let named = withUnsafeMutablePointer(to: &boundAddr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { pointer in
                getsockname(fd, pointer, &length)
            }
        }
        if named != 0 {
            close(fd)
            throw URLError(.cannotConnectToHost)
        }
        listenFD = fd
        let port = UInt16(bigEndian: boundAddr.sin_port)
        Thread.detachNewThread { [weak self] in
            self?.serve()
        }
        return port
    }

    func stop() {
        lock.lock()
        stopped = true
        let fd = listenFD
        listenFD = -1
        lock.unlock()
        if fd >= 0 { close(fd) }
    }

    private func serve() {
        while true {
            lock.lock()
            let fd = listenFD
            let done = stopped
            lock.unlock()
            if done || fd < 0 { return }
            let client = accept(fd, nil, nil)
            if client < 0 { return }
            handle(client)
            close(client)
        }
    }

    private func handle(_ client: Int32) {
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while data.range(of: Data([13, 10, 13, 10])) == nil {
            let n = buffer.withUnsafeMutableBytes { raw -> Int in
                guard let base = raw.baseAddress else { return 0 }
                return read(client, base, raw.count)
            }
            if n <= 0 { return }
            data.append(contentsOf: buffer.prefix(n))
            if data.count > 1024 * 1024 { return }
        }
        let headerEnd = data.range(of: Data([13, 10, 13, 10]))!.upperBound
        let head = String(data: data[..<headerEnd], encoding: .utf8) ?? ""
        let length = contentLength(head)
        var body = data[headerEnd...]
        while body.count < length {
            let n = buffer.withUnsafeMutableBytes { raw -> Int in
                guard let base = raw.baseAddress else { return 0 }
                return read(client, base, raw.count)
            }
            if n <= 0 { break }
            data.append(contentsOf: buffer.prefix(n))
            body = data[headerEnd...]
        }
        if head.contains("X-Albumen-Destination:") {
            lock.lock()
            sawDestination = true
            lock.unlock()
        }
        let mismatch = head.contains("IMG_MISMATCH")
        let digest = mismatch
            ? String(repeating: "ab", count: 32)
            : "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        let response = "HTTP/1.1 201 Created\r\nX-Albumen-Sha256: \(digest)\r\nX-Albumen-Result: stored\r\nX-Albumen-Stored-Path: 2020/2020-05-20/IMG_0001.JPG\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        _ = response.withCString { pointer in
            write(client, pointer, strlen(pointer))
        }
    }

    private func contentLength(_ head: String) -> Int {
        for line in head.split(separator: "\r\n") {
            let parts = line.split(separator: ":", maxSplits: 1).map { $0.trimmingCharacters(in: .whitespaces) }
            if parts.count == 2, parts[0].caseInsensitiveCompare("Content-Length") == .orderedSame {
                return Int(parts[1]) ?? 0
            }
        }
        return 0
    }
}
