// SPDX-License-Identifier: Apache-2.0

import AVFoundation
import Network
import Photos
import SwiftUI
import UIKit
import UniformTypeIdentifiers

@main
struct AlbumenIOSApp: App {
    @UIApplicationDelegateAdaptor(AlbumenPhoneAppDelegate.self) private var appDelegate
    init() { SpeedProbe.startIfRequested() }
    var body: some Scene {
        WindowGroup {
            IOSRoot()
        }
    }
}

struct IOSRoot: View {
    @StateObject private var model = LibraryModel()
    @Environment(\.scenePhase) private var scenePhase
    @State private var picking = false
    @State private var heldFolder: URL?
    @State private var phase: PhonePhase = .starting
    @State private var paired: PairedMac?
    @State private var showConnect = false
    @State private var pairingMessage = ""
    @State private var scanGeneration = 0
    @State private var browser = LanServiceBrowser()
    @State private var paths = PathWatch()
    @State private var phone = PhoneLibrary()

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
        .onAppear {
            LaunchTrace.mark("first-frame")
            MainStallMonitor.startIfRequested()
        }
        .task { await restoreAndWatch() }
        .task { await openVerificationScreen() }
        .onReceive(NotificationCenter.default.publisher(for: PhoneBackupRunner.changed)) { _ in
            Task { await phone.refresh(force: true) }
        }
        .task { await forceVerificationRefresh() }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.willEnterForegroundNotification)) { _ in
            model.wakeReach()
            Task { await phone.refresh(force: false) }
        }
        .onChange(of: scenePhase) { _, newPhase in
            if newPhase == .active {
                PhoneBackupRunner.shared.schedule(reason: "active", delay: 1)
            }
        }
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
            Text("Browse the photos on \(ConnectionCopy.host(LibraryHostName.paired())), or the photos on this iPhone.")
                .multilineTextAlignment(.center)
                .foregroundStyle(AlbumenTheme.mute)
            Button {
                pairingMessage = ""
                showConnect = true
            } label: {
                VStack(spacing: 4) {
                    Text("Connect to Library")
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
                connectMac: paired == nil || model.linkState == .needsPairing ? {
                    pairingMessage = ""
                    showConnect = true
                } : nil,
                pairAgain: paired == nil ? nil : {
                    pairingMessage = ""
                    showConnect = true
                },
                unpairMac: paired == nil ? nil : unpair
            )
        }
    }

    /// Opens a day or the viewer only when a verification launch asks for it.

    /// Verification only: reload the library once, without changing navigation.
    private func forceVerificationRefresh() async {
        let env = ProcessInfo.processInfo.environment
        guard let raw = env["ALBUMEN_FORCE_REFRESH_AFTER"], let delay = Double(raw), delay > 0 else { return }
        var count = 0
        for _ in 0..<6 {
            try? await Task.sleep(nanoseconds: UInt64(delay * 1_000_000_000))
            guard let paired = model.pairedDevice ?? paired else { return }
            model.forgetCatalogTextForVerification()
            await model.connectMac(paired)
            count += 1
            if let root = try? AlbumenDataFolder.root() {
                let marker = root.appendingPathComponent("verification-refresh.txt")
                try? "refreshed \(count)\n".write(to: marker, atomically: true, encoding: .utf8)
            }
        }
    }

    private func openVerificationScreen() async {
        let env = ProcessInfo.processInfo.environment
        guard env["ALBUMEN_OPEN_DAY"] != nil || env["ALBUMEN_OPEN_VIEWER"] != nil else { return }
        for _ in 0..<40 {
            if !model.photos.isEmpty { break }
            try? await Task.sleep(nanoseconds: 250_000_000)
        }
        if let day = env["ALBUMEN_OPEN_DAY"], !day.isEmpty {
            model.openDay = day
        }
        if env["ALBUMEN_OPEN_VIEWER"] != nil {
            let day = env["ALBUMEN_OPEN_DAY"] ?? ""
            let choices = day.isEmpty ? model.photos : model.photos(on: day)
            if let photo = choices.first(where: { MediaKind.kind(of: $0) != "video" }) ?? choices.first {
                model.viewer = photo
            }
        }
    }

    private func restoreAndWatch() async {
        await restore()
        phone.attach(model)
        PhoneBackupRunner.shared.attach(model: model)
        Task { await phone.start() }
        let library = model
        browser.onFound = { base, hostID, legacy in
            Task { @MainActor in
                guard let saved = library.pairedDevice else { return }
                guard LanDiscovery.accept(advertisedHostID: hostID, savedHostID: saved.hostID, legacyHostIDs: legacy) else { return }
                guard saved.baseURL != base else { return }
                // A stale advertisement can carry the right id and a port nobody is serving.
                // Follow it only when that address answers as the paired archive.
                guard await LanDiscovery.answersAsArchive(base: base, token: saved.token, hostID: saved.hostID) else { return }
                library.rememberBonjourEndpoint(base)
                guard let latest = library.pairedDevice, latest.baseURL != base else { return }
                library.retarget(baseURL: base)
                library.wakeReach()
            }
        }
        browser.start()
        paths.start(library)
        await watchMac()
    }

    private func restore() async {
        LaunchTrace.mark("restore-begin")
        let directory = try? AlbumenDataFolder.root()
        let plan = PhoneLaunchPlan.begin(directory: directory)
        if let saved = plan.paired {
            paired = saved
            model.beginPaired(saved, hasSavedLibrary: plan.hasSavedLibrary)
            phase = .library
            LaunchTrace.mark("library-shown saved=\(plan.hasSavedLibrary)")
            if plan.hasSavedLibrary {
                Task {
                    await model.loadSavedLibrary()
                    LaunchTrace.mark("saved-library-drawn photos=\(model.catalog.photos.count)")
                }
            }
            return
        }
        if let url = LibraryBookmark.restore() {
            heldFolder = url
            phase = .library
            await model.openFolder(url)
            return
        }
        model.bootReach(paired: false, hasCache: false)
        phase = .library
        showLibrary()
    }

    private func watchMac() async {
        while !Task.isCancelled {
            _ = model.consumeWake()
            if model.browsingPhonePhotos || (model.pairedDevice == nil && paired == nil) {
                try? await Task.sleep(nanoseconds: 500_000_000)
                continue
            }
            if let current = model.pairedDevice ?? paired {
                await model.connectMac(current)
                if let fresh = model.pairedDevice {
                    paired = fresh
                }
            }
            let delay = max(model.reachDelay, 0.2)
            let slice: UInt64 = 200_000_000
            var waited: Double = 0
            while waited < delay, !Task.isCancelled, !model.consumeWake() {
                try? await Task.sleep(nanoseconds: slice)
                waited += 0.2
            }
        }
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
                    var book = EndpointBookStore.load(directory: directory)
                    book.merge(discovered: payload.urls, hostID: saved.hostID, workingURL: saved.baseURL)
                    try? EndpointBookStore.save(book, directory: directory)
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
            if !failure.hasPrefix("Couldn't reach ") {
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
            EndpointBookStore.clear(directory: directory)
        }
        paired = nil
        model.disconnectMac()
        phase = .library
        showLibrary()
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
                await Self.image(photo, maxPixel: 1920, sharp: true)
            }
            model.thumbs.assetFull = { photo in
                await Self.image(photo, maxPixel: 2400, sharp: true)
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
    private static func image(_ photo: LibraryPhoto, maxPixel: CGFloat, sharp: Bool = false) async -> CGImage? {
        guard let id = photo.assetLocalID else { return nil }
        let asset = PHAsset.fetchAssets(withLocalIdentifiers: [id], options: nil).firstObject
        guard let asset else { return nil }
        return await withCheckedContinuation { continuation in
            let options = PHImageRequestOptions()
            options.deliveryMode = sharp ? .highQualityFormat : .opportunistic
            options.resizeMode = sharp ? .exact : .fast
            options.isNetworkAccessAllowed = true
            options.isSynchronous = false
            var resumed = false
            PHImageManager.default().requestImage(
                for: asset,
                targetSize: CGSize(width: maxPixel, height: maxPixel),
                contentMode: .aspectFit,
                options: options
            ) { image, info in
                guard !resumed else { return }
                let degraded = (info?[PHImageResultIsDegradedKey] as? Bool) ?? false
                if sharp, degraded {
                    return
                }
                if let image, let cg = image.cgImage {
                    resumed = true
                    continuation.resume(returning: cg)
                    return
                }
                if !degraded {
                    resumed = true
                    continuation.resume(returning: image?.cgImage)
                }
            }
        }
    }
}

final class PathWatch: @unchecked Sendable {
    private let monitor = NWPathMonitor()
    private var library: LibraryModel?

    func start(_ library: LibraryModel) {
        self.library = library
        monitor.pathUpdateHandler = { [weak self] _ in
            guard let library = self?.library else { return }
            Task { @MainActor in
                library.wakeReach()
            }
        }
        monitor.start(queue: DispatchQueue(label: "albumen.path"))
    }

    func cancel() {
        monitor.cancel()
    }
}

final class LanServiceBrowser: NSObject, NetServiceBrowserDelegate, NetServiceDelegate {
    var onFound: ((String, String, [String]) -> Void)?
    private let browser = NetServiceBrowser()
    private var resolving: [NetService] = []

    func start() {
        browser.delegate = self
        browser.searchForServices(ofType: LanDiscovery.serviceType, inDomain: "local.")
    }

    func stop() {
        browser.stop()
    }

    func netServiceBrowser(_ browser: NetServiceBrowser, didFind service: NetService, moreComing: Bool) {
        service.delegate = self
        resolving.append(service)
        service.resolve(withTimeout: 5)
    }

    func netServiceBrowser(_ browser: NetServiceBrowser, didRemove service: NetService, moreComing: Bool) {
        resolving.removeAll { $0 === service }
    }

    func netServiceDidResolveAddress(_ sender: NetService) {
        guard sender.port > 0 else { return }
        let host = sender.hostName ?? ""
        let base = LanDiscovery.baseURL(host: host, port: sender.port)
        guard !base.isEmpty else { return }
        let record = NetService.dictionary(fromTXTRecord: sender.txtRecordData() ?? Data())
        let hostID = String(data: record["id"] ?? Data(), encoding: .utf8) ?? ""
        let legacy = LanDiscovery.legacyIDs(String(data: record["legacy"] ?? Data(), encoding: .utf8) ?? "")
        onFound?(base, hostID, legacy)
        resolving.removeAll { $0 === sender }
    }

    func netService(_ sender: NetService, didNotResolve errorDict: [String: NSNumber]) {
        resolving.removeAll { $0 === sender }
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
                Text("You can paste the pairing link from \(ConnectionCopy.host(LibraryHostName.paired())).")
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
        guard let device = Self.screenScanningDevice(),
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

    /// A QR code on a monitor is often read from 15 to 40 cm away. Keep focus
    /// continuous, prefer near subjects, and use the virtual camera that can
    /// switch to the ultra-wide lens for close subjects when the phone has one.
    private static func screenScanningDevice() -> AVCaptureDevice? {
        let device = AVCaptureDevice.default(.builtInTripleCamera, for: .video, position: .back)
            ?? AVCaptureDevice.default(.builtInDualWideCamera, for: .video, position: .back)
            ?? AVCaptureDevice.default(for: .video)
        if let device { prepareForScreenScanning(device) }
        return device
    }

    private static func prepareForScreenScanning(_ device: AVCaptureDevice) {
        guard (try? device.lockForConfiguration()) != nil else { return }
        defer { device.unlockForConfiguration() }
        if device.isFocusModeSupported(.continuousAutoFocus) {
            device.focusMode = .continuousAutoFocus
        }
        if device.isAutoFocusRangeRestrictionSupported {
            device.autoFocusRangeRestriction = .near
        }
        if device.isSmoothAutoFocusSupported {
            device.isSmoothAutoFocusEnabled = true
        }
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
