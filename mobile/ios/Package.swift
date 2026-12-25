// swift-tools-version:5.9
// SPDX-License-Identifier: Apache-2.0

import PackageDescription

let package = Package(
    name: "AlbumenBackup",
    platforms: [
        .iOS(.v17),
        .macOS(.v14),
    ],
    products: [
        .library(name: "AlbumenUpload", targets: ["AlbumenUpload"]),
        .library(name: "AlbumenBackup", targets: ["AlbumenBackup"]),
    ],
    targets: [
        .target(
            name: "AlbumenUpload",
            path: "Sources/AlbumenUpload",
            sources: [
                "BackgroundUpload.swift",
                "BackgroundUploadSession.swift",
                "DestinationCatalog.swift",
                "DestinationUpload.swift",
                "DeviceRoles.swift",
                "ForegroundUpload.swift",
                "ImportPreconditions.swift",
                "ImportReport.swift",
                "MediaKind.swift",
                "OriginalPolicy.swift",
                "Pairing.swift",
                "ReceiverPassword.swift",
                "Sha256Bytes.swift",
                "Sha256File.swift",
                "SourceBackupController.swift",
                "UploadCheck.swift",
                "WebDavUploader.swift",
            ]
        ),
        .target(
            name: "AlbumenBackup",
            dependencies: ["AlbumenUpload"],
            path: "Sources/AlbumenBackup",
            sources: [
                "CameraRollBackup.swift",
                "DestinationScreens.swift",
                "OriginalExport.swift",
                "PhotoLibraryBackup.swift",
                "SourceLibrary.swift",
            ]
        ),
        .testTarget(
            name: "AlbumenUploadTests",
            dependencies: ["AlbumenUpload", "AlbumenBackup"]
        ),
    ]
)
