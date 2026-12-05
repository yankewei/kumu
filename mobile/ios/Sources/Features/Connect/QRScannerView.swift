import AVFoundation
import SwiftUI
import UIKit

struct QRScannerSheet: View {
    let onScanned: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var cameraError: String?
    @State private var isPermissionDenied = false
    @State private var torchOn = false
    @State private var hasTorch = false

    private let frameSize: CGFloat = 248

    var body: some View {
        NavigationStack {
            ZStack {
                if let cameraError {
                    VStack(spacing: 16) {
                        ContentUnavailableView(
                            "无法使用相机",
                            systemImage: "camera.fill",
                            description: Text(cameraError)
                        )
                        if isPermissionDenied {
                            Button("前往系统设置") {
                                if let url = URL(string: UIApplication.openSettingsURLString) {
                                    UIApplication.shared.open(url)
                                }
                            }
                            .buttonStyle(.borderedProminent)
                        }
                    }
                    .padding()
                } else {
                    QRScannerRepresentable(
                        torchOn: torchOn,
                        onTorchAvailable: { available in
                            hasTorch = available
                        },
                        onCode: { code in
                            Haptics.success()
                            onScanned(code)
                            dismiss()
                        },
                        onError: { message, permissionDenied in
                            cameraError = message
                            isPermissionDenied = permissionDenied
                        }
                    )
                    .ignoresSafeArea()

                    scannerOverlay
                }
            }
            .navigationTitle("扫描配对二维码")
            .navigationBarTitleDisplayMode(.inline)
            .toolbarBackground(.ultraThinMaterial, for: .navigationBar)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消") { dismiss() }
                }
                if hasTorch && cameraError == nil {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button {
                            Haptics.lightTap()
                            torchOn.toggle()
                        } label: {
                            Image(systemName: torchOn ? "flashlight.on.fill" : "flashlight.off.fill")
                        }
                        .accessibilityLabel(torchOn ? "关闭手电筒" : "打开手电筒")
                    }
                }
            }
        }
    }

    private var scannerOverlay: some View {
        ZStack {
            // Dimmed scrim with transparent rounded cutout in the center.
            Color.black.opacity(0.52)
                .ignoresSafeArea()
                .reverseMask {
                    RoundedRectangle(cornerRadius: 22, style: .continuous)
                        .frame(width: frameSize, height: frameSize)
                }

            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .strokeBorder(Color.white.opacity(0.9), lineWidth: 2)
                .frame(width: frameSize, height: frameSize)
                .shadow(color: .black.opacity(0.35), radius: 8)

            VStack {
                Spacer()
                Text("将桌面端 Kumu 的配对二维码置于框内")
                    .font(.footnote.weight(.medium))
                    .foregroundStyle(.white)
                    .padding(.horizontal, 16)
                    .padding(.vertical, 9)
                    .background(.ultraThinMaterial, in: Capsule())
                    .environment(\.colorScheme, .dark)
                    .padding(.bottom, 48)
            }
        }
        .allowsHitTesting(false)
    }
}

private extension View {
    func reverseMask<Mask: View>(@ViewBuilder _ mask: () -> Mask) -> some View {
        self.mask {
            Rectangle()
                .overlay {
                    mask()
                        .blendMode(.destinationOut)
                }
                .compositingGroup()
        }
    }
}

private struct QRScannerRepresentable: UIViewControllerRepresentable {
    let torchOn: Bool
    let onTorchAvailable: (Bool) -> Void
    let onCode: (String) -> Void
    let onError: (String, Bool) -> Void

    func makeUIViewController(context: Context) -> QRScannerViewController {
        QRScannerViewController(
            onTorchAvailable: onTorchAvailable,
            onCode: onCode,
            onError: onError
        )
    }

    func updateUIViewController(_ uiViewController: QRScannerViewController, context: Context) {
        uiViewController.setTorch(on: torchOn)
    }
}

private final class QRScannerViewController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    private let onTorchAvailable: (Bool) -> Void
    private let onCode: (String) -> Void
    private let onError: (String, Bool) -> Void
    private let session = AVCaptureSession()
    private var videoDevice: AVCaptureDevice?
    private var previewLayer: AVCaptureVideoPreviewLayer?
    private var didDeliver = false

    init(
        onTorchAvailable: @escaping (Bool) -> Void,
        onCode: @escaping (String) -> Void,
        onError: @escaping (String, Bool) -> Void
    ) {
        self.onTorchAvailable = onTorchAvailable
        self.onCode = onCode
        self.onError = onError
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black

        let authStatus = AVCaptureDevice.authorizationStatus(for: .video)
        if authStatus == .denied || authStatus == .restricted {
            onError("请在系统设置中允许 Kumu 访问相机，或返回使用「粘贴配对链接」。", true)
            return
        }

        guard let device = AVCaptureDevice.default(for: .video) else {
            onError("未检测到可用相机，请在桌面端复制配对链接后使用「粘贴配对链接」。", false)
            return
        }
        videoDevice = device
        DispatchQueue.main.async { [onTorchAvailable] in
            onTorchAvailable(device.hasTorch)
        }

        do {
            let input = try AVCaptureDeviceInput(device: device)
            guard session.canAddInput(input) else {
                onError("无法初始化相机输入。", false)
                return
            }
            session.addInput(input)

            let output = AVCaptureMetadataOutput()
            guard session.canAddOutput(output) else {
                onError("无法配置二维码识别输出。", false)
                return
            }
            session.addOutput(output)
            output.setMetadataObjectsDelegate(self, queue: .main)
            output.metadataObjectTypes = [.qr]

            let preview = AVCaptureVideoPreviewLayer(session: session)
            preview.videoGravity = .resizeAspectFill
            preview.frame = view.layer.bounds
            view.layer.addSublayer(preview)
            self.previewLayer = preview

            DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                self?.session.startRunning()
            }
        } catch {
            onError(error.localizedDescription, false)
        }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        previewLayer?.frame = view.layer.bounds
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        setTorch(on: false)
        if session.isRunning {
            DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                self?.session.stopRunning()
            }
        }
    }

    func setTorch(on: Bool) {
        guard let device = videoDevice, device.hasTorch else { return }
        do {
            try device.lockForConfiguration()
            device.torchMode = on ? .on : .off
            device.unlockForConfiguration()
        } catch {
            // Ignore torch configuration errors silently.
        }
    }

    func metadataOutput(
        _ output: AVCaptureMetadataOutput,
        didOutput metadataObjects: [AVMetadataObject],
        from connection: AVCaptureConnection
    ) {
        guard !didDeliver,
              let obj = metadataObjects.first as? AVMetadataMachineReadableCodeObject,
              let value = obj.stringValue else {
            return
        }
        didDeliver = true
        setTorch(on: false)
        session.stopRunning()
        onCode(value)
    }
}
