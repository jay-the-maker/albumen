// swift-tools-version:5.9
// SPDX-License-Identifier: Apache-2.0

import PackageDescription

let package = Package(
    name: "AlbumenDataFolderCheck",
    targets: [
        .target(
            name: "AlbumenFolder",
            path: "Shared",
            exclude: [
                "CaptureDate.swift",
                "FolderLibrary.swift",
                "LibraryModel.swift",
                "LibraryPhoto.swift",
                "LibraryViews.swift",
                "PrivacyInfo.xcprivacy",
                "ThumbnailStore.swift",
            ],
            sources: ["BrowserState.swift", "DataFolder.swift"]
        ),
        .testTarget(
            name: "AlbumenDataFolderTests",
            dependencies: ["AlbumenFolder"],
            path: "DataFolderTests"
        ),
    ]
)
