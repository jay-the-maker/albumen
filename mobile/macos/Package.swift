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
                "FolderLibrary.swift",
                "LibraryModel.swift",
                "LibraryViews.swift",
                "RemoteSyncViews.swift",
                "PrivacyInfo.xcprivacy",
                "ThumbnailStore.swift",
            ],
            sources: [
                "Annotations.swift",
                "AppVersionText.swift",
                "BackupStatus.swift",
                "BrowserState.swift",
                "CaptureDate.swift",
                "DataFolder.swift",
                "DevelopRender.swift",
                "DeviceRoles.swift",
                "LanLibrary.swift",
                "LibraryCatalogBuilder.swift",
                "LibraryOrganize.swift",
                "LibraryPhoto.swift",
                "LibrarySearch.swift",
                "MediaKind.swift",
                "MediaPlayback.swift",
                "FileThumbnail.swift",
                "OfflineLibrary.swift",
                "PhoneBackupState.swift",
                "PhoneCaptureTime.swift",
                "UploadQueue.swift",
                "RemoteSync.swift",
                "PairingState.swift",
                "PeoplePetsIndexer.swift",
                "PlaceCluster.swift",
                "PreviewStore.swift",
                "PreviewSync.swift",
                "VideoTranscription.swift",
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
            path: "Tests"
        ),
    ]
)
