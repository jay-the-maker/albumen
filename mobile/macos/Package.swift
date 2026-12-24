// swift-tools-version:5.9
// SPDX-License-Identifier: Apache-2.0

import PackageDescription

var normieExclude: [String] = []
#if os(Linux)
// Face-crop tests use CoreGraphics, which Linux Swift does not ship.
normieExclude = ["FaceCropTests.swift"]
#endif

let package = Package(
    name: "AlbumenDataFolderCheck",
    targets: [
        .target(
            name: "AlbumenFolder",
            path: "Shared",
            exclude: [
                "FolderLibrary.swift",
                "LibraryModel.swift",
                "LibraryViews.swift",
                "PrivacyInfo.xcprivacy",
                "ThumbnailStore.swift",
            ],
            sources: [
                "Annotations.swift",
                "BrowserState.swift",
                "CaptureDate.swift",
                "DataFolder.swift",
                "DeviceRoles.swift",
                "LanLibrary.swift",
                "LibraryCatalogBuilder.swift",
                "LibraryPhoto.swift",
                "LibrarySearch.swift",
                "MediaKind.swift",
                "MediaPlayback.swift",
                "PeoplePetsIndexer.swift",
                "PlaceCluster.swift",
                "VisionCluster.swift",
                "Sha256.swift",
                "SidecarInspect.swift",
            ]
        ),
        .testTarget(
            name: "AlbumenDataFolderTests",
            dependencies: ["AlbumenFolder"],
            path: "DataFolderTests"
        ),
        .testTarget(
            name: "AlbumenNormieTests",
            dependencies: ["AlbumenFolder"],
            path: "Tests",
            exclude: normieExclude
        ),
    ]
)
