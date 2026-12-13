// SPDX-License-Identifier: Apache-2.0

import AVFoundation
import Photos
import SwiftUI
import UIKit
import UniformTypeIdentifiers

@main
struct AlbumenIOSApp: App {
    var body: some Scene {
        WindowGroup {
            IOSRoot()
        }
    }
}

struct IOSRoot: View {
    @StateObject private var model = LibraryModel()
    @State private var picking = false
    @State private var heldFolder: URL?
    @State private var phase: PhonePhase = .starting
    @State private var paired: PairedMac?
    @State private var showConnect = false
    @State private var pairingMessage = ""
    @State private var scanGeneration = 0

    private enum PhonePhase {
        case starting
        case welcome
        case library
    }

    var body: some View {
        Group {
            switch phase {
            case .starting:
                ProgressView()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(AlbumenTheme.canvas)
            case .welcome:
                welcome
            case .library:
                library
            }
        }
        .preferredColorScheme(.dark)
        .task { await restore() }
        .sheet(isPresented: $showConnect) {
            ConnectMacSheet(message: $pairingMessage, scanGeneration: $scanGeneration) { code, roles, name in
                Task { await submit(code, roles: roles, deviceName: name) }
            }
        }
        .fileImporter(isPresented: $picking, allowedContentTypes: [.folder], allowsMultipleSelection: false) { result in
            guard case let .success(urls) = result, let url = urls.first else { return }
            _ = url.startAccessingSecurityScopedResource()
            heldFolder = url
            phase = .library
            Task { await model.openFolder(url) }
        }
    }

    private var welcome: some View {
        VStack(spacing: 20) {
            Spacer()
            Text("Albumen")
                .font(.largeTitle.weight(.semibold))
                .foregroundStyle(AlbumenTheme.ink)
            Text("Browse the photos on your Mac, or the photos on this iPhone.")
                .multilineTextAlignment(.center)
                .foregroundStyle(AlbumenTheme.mute)
            Button {
                pairingMessage = ""
                showConnect = true
            } label: {
                VStack(spacing: 4) {
                    Text("Connect to Mac")
                        .font(.headline)
                    Text("Scan QR Code")
                        .font(.caption)
                }
                .frame(maxWidth: 280)
                .padding(.vertical, 8)
            }
            .buttonStyle(.borderedProminent)
            Button("Photos on this iPhone") { showLibrary() }
                .buttonStyle(.bordered)
            Spacer()
        }
        .padding(32)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(AlbumenTheme.canvas)
    }

    private var library: some View {
        ZStack {
            LibraryScreen(
                model: model,
                chooseFolder: { picking = true },
                chooseLibrary: showLibrary,
                openMac: paired == nil ? nil : { Task { await reopenMac() } },
                reconnectMac: paired == nil ? nil : { Task { await reopenMac() } },
                unpairMac: paired == nil ? nil : unpair
            )
            if model.macUnreachable {
                notice(
                    "Couldn't reach your Mac — make sure you're on the same Wi-Fi and Albumen is open on your Mac",
                    primary: "Retry"
                ) {
                    Task { await reopenMac() }
                }
            } else if model.macNeedsPairing {
                notice(
                    "This iPhone is no longer paired. Scan the code on your Mac to connect again.",
                    primary: "Scan again"
                ) {
                    pairingMessage = ""
                    showConnect = true
                }
            }
        }
    }

    private func notice(_ title: String, primary: String, action: @escaping () -> Void) -> some View {
        VStack(spacing: 16) {
            Text(title)
                .font(.title3.weight(.semibold))
                .multilineTextAlignment(.center)
                .foregroundStyle(AlbumenTheme.ink)
            Button(primary, action: action)
                .buttonStyle(.borderedProminent)
            Button("Photos on this iPhone", action: showLibrary)
                .buttonStyle(.bordered)
            Button("Unpair", action: unpair)
                .buttonStyle(.bordered)
        }
        .padding(28)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(AlbumenTheme.canvas)
    }

    private func restore() async {
        if let directory = try? AlbumenDataFolder.root(),
           let saved = PairingStore.load(directory: directory)
        {
            paired = saved
            await model.connectMac(saved)
            phase = .library
            return
        }
        if let url = LibraryBookmark.restore() {
            heldFolder = url
            await model.openFolder(url)
            phase = .library
            return
        }
        phase = .welcome
    }

    private func submit(_ raw: String, roles: DeviceRoles, deviceName: String) async {
        guard let payload = PairingPayload.parse(raw) else {
            pairingMessage = "That code is not an Albumen pairing link."
            return
        }
        pairingMessage = "Connecting…"
        var failure = PairingFailureNote.message(statusCode: nil, networkDescription: nil)
        for base in payload.urls {
            let outcome = await model.exchangePairing(
                base: base,
                token: payload.token,
                roles: roles,
                deviceName: deviceName
            )
            if let saved = outcome.paired {
                if let directory = try? AlbumenDataFolder.root() {
                    try? PairingStore.save(saved, directory: directory)
                    try? DeviceRoleStore.save(roles, directory: directory)
                }
                paired = saved
                showConnect = false
                pairingMessage = ""
                phase = .library
                await model.connectMac(saved)
                return
            }
            if !outcome.message.isEmpty {
                failure = outcome.message
            }
            if !failure.contains("Couldn't reach your Mac") {
                break
            }
        }
        pairingMessage = failure
        scanGeneration += 1
    }

    private func reopenMac() async {
        guard let paired else { return }
        await model.connectMac(paired)
    }

    private func unpair() {
        if let directory = try? AlbumenDataFolder.root() {
            PairingStore.unpair(directory: directory)
        }
        paired = nil
        model.disconnectMac()
        phase = .welcome
    }

    private func showLibrary() {
        phase = .library
        Task {
            let status = await Self.access()
            guard status == .authorized || status == .limited else {
                model.status = "Albumen can show a folder you choose, or the photos this iPhone allows it to read."
                return
            }
            model.busy = true
            model.status = "Reading photos…"
            let photos = Self.loadAssets()
            model.thumbs.assetThumbnail = { photo in
                await Self.image(photo, maxPixel: 480)
            }
            model.thumbs.assetFull = { photo in
                await Self.image(photo, maxPixel: 2400)
            }
            let label = status == .limited ? "Photos this iPhone allows Albumen to read" : "Photos on this iPhone"
            model.show(assets: photos, label: label)
            model.busy = false
        }
    }

    private static func access() async -> PHAuthorizationStatus {
        let current = PHPhotoLibrary.authorizationStatus(for: .readWrite)
        if current == .notDetermined {
            return await PHPhotoLibrary.requestAuthorization(for: .readWrite)
        }
        return current
    }

    private static func loadAssets() -> [LibraryPhoto] {
        let options = PHFetchOptions()
        options.sortDescriptors = [NSSortDescriptor(key: "creationDate", ascending: false)]
        let result = PHAsset.fetchAssets(with: .image, options: options)
        var items: [LibraryPhoto] = []
        items.reserveCapacity(result.count)
        result.enumerateObjects { asset, _, _ in
            let date = asset.creationDate
            let day = date.map(CaptureDate.isoDay) ?? ""
            items.append(
                LibraryPhoto(
                    id: asset.localIdentifier,
                    name: day.isEmpty ? "Photo" : day,
                    date: date,
                    day: day,
                    fileURL: nil,
                    assetLocalID: asset.localIdentifier
                )
            )
        }
        return items
    }

    /// A preview for the grid or the viewer. The asset is not changed.
    private static func image(_ photo: LibraryPhoto, maxPixel: CGFloat) async -> CGImage? {
        guard let id = photo.assetLocalID else { return nil }
        let asset = PHAsset.fetchAssets(withLocalIdentifiers: [id], options: nil).firstObject
        guard let asset else { return nil }
        return await withCheckedContinuation { continuation in
            let options = PHImageRequestOptions()
            options.deliveryMode = .highQualityFormat
            options.resizeMode = .fast
            options.isNetworkAccessAllowed = true
            options.isSynchronous = false
            var resumed = false
            PHImageManager.default().requestImage(
                for: asset,
                targetSize: CGSize(width: maxPixel, height: maxPixel),
                contentMode: .aspectFit,
                options: options
            ) { image, _ in
                guard !resumed else { return }
                resumed = true
                continuation.resume(returning: image?.cgImage)
            }
        }
    }
}

struct ConnectMacSheet: View {
    @Binding var message: String
    @Binding var scanGeneration: Int
    var submit: (String, DeviceRoles, String) -> Void
    @State private var paste = ""
    @State private var roles = DeviceRoles.pairedPhone
    @State private var deviceName = DeviceIdentity.machineName
    @State private var scannerArmed = true
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            VStack(spacing: 16) {
                QRScanner(armed: scannerArmed) { code in
                    scannerArmed = false
                    submit(code, roles, deviceName)
                }
                .frame(height: 280)
                .clipShape(RoundedRectangle(cornerRadius: 12))
                TextField("Name", text: $deviceName)
                    .textFieldStyle(.roundedBorder)
                DeviceRoleToggles(roles: $roles) { _ in }
                Text("You can paste the pairing link from your Mac.")
                    .font(.caption)
                    .foregroundStyle(AlbumenTheme.mute)
                    .frame(maxWidth: .infinity, alignment: .leading)
                TextField("Pairing link", text: $paste)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .textFieldStyle(.roundedBorder)
                if !message.isEmpty {
                    Text(message)
                        .font(.callout)
                        .multilineTextAlignment(.center)
                        .foregroundStyle(AlbumenTheme.ink)
                }
                Button("Pair") { submit(paste, roles, deviceName) }
                    .buttonStyle(.borderedProminent)
                    .disabled(paste.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                Spacer()
            }
            .padding(16)
            .background(AlbumenTheme.canvas)
            .navigationTitle("Scan QR Code")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close") { dismiss() }
                }
            }
        }
        .preferredColorScheme(.dark)
        .onChange(of: scanGeneration) { _, _ in
            scannerArmed = true
        }
    }
}

struct QRScanner: UIViewControllerRepresentable {
    var armed: Bool
    var onCode: (String) -> Void

    func makeUIViewController(context: Context) -> QRCaptureController {
        let controller = QRCaptureController()
        controller.onCode = onCode
        return controller
    }

    func updateUIViewController(_ controller: QRCaptureController, context: Context) {
        controller.onCode = onCode
        if armed {
            controller.rearm()
        }
    }
}

final class QRCaptureController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    var onCode: ((String) -> Void)?
    private let session = AVCaptureSession()
    private let sessionQueue = DispatchQueue(label: "albumen.qr.session")
    private var delivered = false
    private var preview: AVCaptureVideoPreviewLayer?

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized:
            configure()
        case .notDetermined:
            AVCaptureDevice.requestAccess(for: .video) { [weak self] granted in
                guard granted else { return }
                DispatchQueue.main.async { self?.configure() }
            }
        default:
            break
        }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        preview?.frame = view.bounds
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        let capture = session
        sessionQueue.async {
            if capture.isRunning {
                capture.stopRunning()
            }
        }
    }

    private func configure() {
        session.beginConfiguration()
        session.sessionPreset = .high
        guard let device = AVCaptureDevice.default(for: .video),
              let input = try? AVCaptureDeviceInput(device: device),
              session.canAddInput(input)
        else {
            session.commitConfiguration()
            return
        }
        session.addInput(input)
        let output = AVCaptureMetadataOutput()
        guard session.canAddOutput(output) else {
            session.commitConfiguration()
            return
        }
        session.addOutput(output)
        output.setMetadataObjectsDelegate(self, queue: .main)
        if output.availableMetadataObjectTypes.contains(.qr) {
            output.metadataObjectTypes = [.qr]
        }
        session.commitConfiguration()
        let layer = AVCaptureVideoPreviewLayer(session: session)
        layer.videoGravity = .resizeAspectFill
        layer.frame = view.bounds
        view.layer.addSublayer(layer)
        preview = layer
        let capture = session
        sessionQueue.async {
            capture.startRunning()
        }
    }

    func metadataOutput(
        _ output: AVCaptureMetadataOutput,
        didOutput metadataObjects: [AVMetadataObject],
        from connection: AVCaptureConnection
    ) {
        guard !delivered,
              let code = metadataObjects.first as? AVMetadataMachineReadableCodeObject,
              code.type == .qr,
              let text = code.stringValue
        else { return }
        delivered = true
        let capture = session
        sessionQueue.async {
            if capture.isRunning {
                capture.stopRunning()
            }
        }
        onCode?(text)
    }

    /// Pairing can fail after the camera already read a code, including when
    /// local network permission was just granted. The next scan should work
    /// without leaving this screen.
    func rearm() {
        guard delivered else { return }
        delivered = false
        let capture = session
        sessionQueue.async {
            if !capture.isRunning {
                capture.startRunning()
            }
        }
    }
}
