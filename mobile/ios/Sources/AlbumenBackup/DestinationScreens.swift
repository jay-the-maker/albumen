// SPDX-License-Identifier: Apache-2.0

import Foundation
import AlbumenUpload

#if canImport(SwiftUI)
import SwiftUI

/// The destinations the receiver advertised, and the one the person chose.
public struct DestinationPickerView: View {
    @Binding var state: DestinationPickerState

    public init(state: Binding<DestinationPickerState>) {
        _state = state
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Destination")
                .font(.headline)
            if state.destinations.isEmpty {
                Text("The receiver has not advertised a destination yet.")
            }
            ForEach(state.destinations, id: \.id) { destination in
                Button {
                    state.selectedId = destination.id
                } label: {
                    VStack(alignment: .leading, spacing: 4) {
                        HStack {
                            Text(destination.label)
                                .font(.body)
                            Spacer()
                            Text(destination.status.badge)
                                .font(.caption)
                        }
                        Text(destination.layout)
                            .font(.caption)
                        Text(DestinationFreeSpace.text(destination.freeBytes))
                            .font(.caption)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .accessibilityAddTraits(state.selectedId == destination.id ? .isSelected : [])
            }
            if case .refused(let reason) = state.startGate(), state.selectedId != nil {
                Text(reason)
            }
        }
    }
}

/// What has to be true before an import starts, in plain language.
public struct ImportPreconditionView: View {
    public let report: PreconditionReport

    public init(report: PreconditionReport) {
        self.report = report
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(report.ready ? "Ready to import." : "The import has not started.")
                .font(.headline)
            ForEach(report.blockers, id: \.self) { line in
                Text(line)
            }
            ForEach(report.warnings, id: \.self) { line in
                Text(line)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
#endif
