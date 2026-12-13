// SPDX-License-Identifier: Apache-2.0

import Foundation

public enum PhotosAccess: Equatable, Sendable {
    case full
    case limited
    case denied
    case notDetermined
}

/// Facts the start screen can know without reading a photograph.
public struct ImportPreconditions: Equatable, Sendable {
    public var photos: PhotosAccess
    public var receiverReachable: Bool
    public var receiverPaired: Bool
    public var destination: DestinationPickerState
    public var phoneFreeBytes: UInt64
    public var phoneScratchMinimum: UInt64
    public var estimatedPassBytes: UInt64

    public init(
        photos: PhotosAccess,
        receiverReachable: Bool,
        receiverPaired: Bool,
        destination: DestinationPickerState,
        phoneFreeBytes: UInt64,
        phoneScratchMinimum: UInt64,
        estimatedPassBytes: UInt64
    ) {
        self.photos = photos
        self.receiverReachable = receiverReachable
        self.receiverPaired = receiverPaired
        self.destination = destination
        self.phoneFreeBytes = phoneFreeBytes
        self.phoneScratchMinimum = phoneScratchMinimum
        self.estimatedPassBytes = estimatedPassBytes
    }
}

public struct PreconditionReport: Equatable, Sendable {
    public var ready: Bool
    public var blockers: [String]
    public var warnings: [String]

    public init(ready: Bool, blockers: [String], warnings: [String]) {
        self.ready = ready
        self.blockers = blockers
        self.warnings = warnings
    }
}

public enum ImportPreconditionCheck {
    public static func evaluate(_ input: ImportPreconditions) -> PreconditionReport {
        var blockers: [String] = []
        var warnings: [String] = []
        switch input.photos {
        case .full:
            break
        case .limited:
            blockers.append("Photos access is limited to selected items, so the import has not started.")
        case .denied:
            blockers.append("Photos access is off, so the import has not started.")
        case .notDetermined:
            blockers.append("Photos access has not been granted, so the import has not started.")
        }
        if !input.receiverReachable {
            blockers.append("The receiver is not reachable, so the import has not started.")
        }
        if !input.receiverPaired {
            blockers.append("The receiver is not paired, so the import has not started.")
        }
        switch input.destination.startGate() {
        case .allowed(let destination):
            if input.estimatedPassBytes > destination.freeBytes {
                warnings.append("The destination has less free space than this pass needs.")
            }
        case .refused(let reason):
            blockers.append(reason)
        }
        if input.phoneFreeBytes < input.phoneScratchMinimum {
            warnings.append("The phone has little free space for exporting originals.")
        }
        return PreconditionReport(ready: blockers.isEmpty, blockers: blockers, warnings: warnings)
    }
}
