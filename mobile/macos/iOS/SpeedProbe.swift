// SPDX-License-Identifier: Apache-2.0
#if os(iOS)
import Darwin
import Foundation
import QuartzCore
import SwiftUI
import UIKit
import os

/// Opt-in timing for scripts/measure-ios-speed.sh. Nothing runs unless
/// ALBUMEN_SPEED_LOG names a file in the test's own folder.
final class SpeedProbe: NSObject {
    static let enabled: Bool = {
        !(ProcessInfo.processInfo.environment["ALBUMEN_SPEED_LOG"] ?? "").isEmpty
    }()
    static let shared = SpeedProbe()

    private let signposter = OSSignposter(subsystem: "photos.albumen.browse.ios", category: .pointsOfInterest)
    private let queue = DispatchQueue(label: "photos.albumen.speed-probe")
    private var handle: FileHandle?
    private var link: CADisplayLink?
    private var previous: CFTimeInterval?
    private var frames: [[Double]] = []
    private var lastFlush = Date().timeIntervalSince1970
    private var gridPending = false
    private var gridDone = false
    private var launchState: OSSignpostIntervalState?
    private var openState: OSSignpostIntervalState?
    private var pendingOpen: PendingOpen?
    private var serial = 0

    private struct PendingOpen {
        let id: String
        let start: UInt64
        let serial: Int
        var scheduled = false
    }

    static func startIfRequested() {
        guard enabled else { return }
        shared.start()
    }

    private func start() {
        guard link == nil, let path = ProcessInfo.processInfo.environment["ALBUMEN_SPEED_LOG"] else { return }
        FileManager.default.createFile(atPath: path, contents: Data())
        handle = FileHandle(forWritingAtPath: path)
        launchState = signposter.beginInterval("FirstGrid")
        let made = CADisplayLink(target: self, selector: #selector(tick(_:)))
        made.add(to: .main, forMode: .common)
        link = made
    }

    private func write(_ event: String, _ fields: [String: Any] = [:]) {
        var row = fields
        row["event"] = event
        row["t"] = Date().timeIntervalSince1970
        guard JSONSerialization.isValidJSONObject(row),
              var data = try? JSONSerialization.data(withJSONObject: row, options: [.sortedKeys]) else { return }
        data.append(0x0A)
        let output = data
        queue.async { [handle] in
            try? handle?.write(contentsOf: output)
        }
    }

    @objc private func tick(_ link: CADisplayLink) {
        let now = Date().timeIntervalSince1970
        if let previous {
            let interval = (link.timestamp - previous) * 1000
            let expected = (link.targetTimestamp - link.timestamp) * 1000
            if interval > 0, expected > 0 {
                frames.append([now, interval, expected])
            }
        }
        previous = link.timestamp
        if now - lastFlush >= 0.5, !frames.isEmpty {
            write("frames", ["frames": frames])
            frames.removeAll(keepingCapacity: true)
            lastFlush = now
        }
    }

    /// Runs after two display updates: the first can arrive before the change
    /// is committed, the second is after that frame had a chance to render.
    private func afterRender(_ body: @escaping () -> Void) {
        FrameWaiter.wait { FrameWaiter.wait(body) }
    }

    private static func processStart() -> Double? {
        var info = kinfo_proc()
        var size = MemoryLayout<kinfo_proc>.stride
        var mib: [Int32] = [CTL_KERN, KERN_PROC, KERN_PROC_PID, getpid()]
        guard sysctl(&mib, 4, &info, &size, nil, 0) == 0 else { return nil }
        let start = info.kp_proc.p_un.__p_starttime
        return Double(start.tv_sec) + Double(start.tv_usec) / 1_000_000
    }

    func gridThumbnailShown() {
        guard !gridPending, !gridDone else { return }
        gridPending = true
        afterRender { [weak self] in
            guard let self, !self.gridDone else { return }
            self.gridDone = true
            let now = Date().timeIntervalSince1970
            var fields: [String: Any] = [:]
            if let start = Self.processStart() { fields["process_ms"] = (now - start) * 1000 }
            if let raw = ProcessInfo.processInfo.environment["ALBUMEN_SPEED_LAUNCH_TIME"], let start = Double(raw) {
                fields["launch_ms"] = (now - start) * 1000
            }
            self.write("grid", fields)
            if let state = self.launchState {
                self.signposter.endInterval("FirstGrid", state)
                self.launchState = nil
            }
        }
    }

    func openStarted(_ id: String) {
        serial += 1
        if let state = openState { signposter.endInterval("OpenPhoto", state) }
        openState = signposter.beginInterval("OpenPhoto")
        pendingOpen = PendingOpen(id: id, start: DispatchTime.now().uptimeNanoseconds, serial: serial)
        write("open_start", ["photo": id])
    }

    func fullPhotoShown(_ id: String, width: Int, height: Int) {
        guard var pending = pendingOpen, pending.id == id, !pending.scheduled else { return }
        pending.scheduled = true
        pendingOpen = pending
        let token = pending.serial
        afterRender { [weak self] in
            guard let self, let current = self.pendingOpen, current.serial == token else { return }
            self.pendingOpen = nil
            let ms = Double(DispatchTime.now().uptimeNanoseconds - current.start) / 1_000_000
            self.write("open", ["photo": id, "ms": ms, "width": width, "height": height])
            if let state = self.openState {
                self.signposter.endInterval("OpenPhoto", state)
                self.openState = nil
            }
        }
    }
}

private final class FrameWaiter: NSObject {
    private var link: CADisplayLink?
    private var body: (() -> Void)?

    static func wait(_ body: @escaping () -> Void) {
        let waiter = FrameWaiter()
        waiter.body = body
        let link = CADisplayLink(target: waiter, selector: #selector(tick))
        waiter.link = link
        link.add(to: .main, forMode: .common)
    }

    @objc private func tick() {
        link?.invalidate()
        link = nil
        let action = body
        body = nil
        action?()
    }
}

private struct SpeedGridModifier: ViewModifier {
    let filled: Bool

    func body(content: Content) -> some View {
        content
            .onAppear { if filled { SpeedProbe.shared.gridThumbnailShown() } }
            .onChange(of: filled) { _, now in
                if now { SpeedProbe.shared.gridThumbnailShown() }
            }
    }
}

extension View {
    @ViewBuilder
    func speedGridProbe(filled: Bool) -> some View {
        if SpeedProbe.enabled {
            modifier(SpeedGridModifier(filled: filled))
        } else {
            self
        }
    }
}
#endif
