import SwiftUI
import SwiftTerm
import UIKit

/// Live terminal controller bridging binary VT frames into SwiftTerm's `TerminalView`.
@MainActor
final class TerminalController {
    fileprivate weak var view: TerminalView?
    fileprivate var latestGridSize: (cols: Int, rows: Int)?
    private var pendingChunks: [Data] = []

    func attach(view: TerminalView) {
        self.view = view
        if !pendingChunks.isEmpty {
            let chunks = pendingChunks
            pendingChunks.removeAll()
            for chunk in chunks {
                feed(chunk)
            }
        }
    }

    func feed(_ data: Data) {
        guard !data.isEmpty else { return }
        guard let view else {
            pendingChunks.append(data)
            return
        }
        let bytes = [UInt8](data)
        view.feed(byteArray: bytes[...])
    }

    func clearScreen() {
        feed(Data("\u{1B}[2J\u{1B}[H".utf8))
    }

    func currentGridSize() -> (cols: Int, rows: Int)? {
        latestGridSize
    }

    func focusKeyboard() {
        _ = view?.becomeFirstResponder()
    }

    func dismissKeyboard() {
        _ = view?.resignFirstResponder()
    }
}

struct SwiftTermView: UIViewRepresentable {
    let controller: TerminalController
    let fontSize: CGFloat
    let isInteractive: Bool
    let onResize: (Int, Int) -> Void
    let onSendBytes: (Data) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(
            controller: controller,
            isInteractive: isInteractive,
            onResize: onResize,
            onSendBytes: onSendBytes
        )
    }

    func makeUIView(context: Context) -> TerminalView {
        let tv = TerminalView(frame: .zero)
        tv.terminalDelegate = context.coordinator
        tv.font = UIFont.monospacedSystemFont(ofSize: fontSize, weight: .regular)
        tv.nativeBackgroundColor = UIColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 1.0)
        tv.nativeForegroundColor = UIColor(red: 0.11, green: 0.11, blue: 0.12, alpha: 1.0)
        tv.caretColor = UIColor(red: 0.11, green: 0.11, blue: 0.12, alpha: 1.0)
        // Do NOT set `tv.backgroundColor`: SwiftTerm relies on `isOpaque = false`
        // + `layer.backgroundColor` so `context.clear(dirtyRect)` stays transparent
        // instead of clearing an opaque backing store to black.
        tv.isOpaque = false
        tv.layer.backgroundColor = UIColor.white.cgColor
        tv.inputAccessoryView = nil
        tv.installColors(Self.lightAnsiPalette)
        tv.isUserInteractionEnabled = true
        controller.attach(view: tv)
        return tv
    }

    func updateUIView(_ uiView: TerminalView, context: Context) {
        context.coordinator.isInteractive = isInteractive
        context.coordinator.onResize = onResize
        context.coordinator.onSendBytes = onSendBytes
        if abs(uiView.font.pointSize - fontSize) > 0.1 {
            uiView.font = UIFont.monospacedSystemFont(ofSize: fontSize, weight: .regular)
        }
    }

    private static let lightAnsiPalette: [SwiftTerm.Color] = [
        rgb(0x1c, 0x1c, 0x1e), // black
        rgb(0xc9, 0x2a, 0x2a), // red
        rgb(0x2b, 0x8a, 0x3e), // green
        rgb(0xb0, 0x72, 0x19), // yellow
        rgb(0x18, 0x64, 0xab), // blue
        rgb(0x86, 0x2e, 0x9c), // magenta
        rgb(0x0b, 0x72, 0x85), // cyan
        rgb(0x6c, 0x75, 0x7d), // white (muted gray on white bg)
        rgb(0x49, 0x50, 0x57), // bright black
        rgb(0xe0, 0x31, 0x31), // bright red
        rgb(0x2f, 0x9e, 0x44), // bright green
        rgb(0xc8, 0x7d, 0x0a), // bright yellow
        rgb(0x1c, 0x7e, 0xd6), // bright blue
        rgb(0xae, 0x3e, 0xc9), // bright magenta
        rgb(0x10, 0x98, 0xad), // bright cyan
        rgb(0x11, 0x11, 0x11), // bright white (dark ink on white bg)
    ]

    private static func rgb(_ r: UInt8, _ g: UInt8, _ b: UInt8) -> SwiftTerm.Color {
        SwiftTerm.Color(
            red: UInt16(r) * 257,
            green: UInt16(g) * 257,
            blue: UInt16(b) * 257
        )
    }

    final class Coordinator: NSObject, TerminalViewDelegate {
        let controller: TerminalController
        var isInteractive: Bool
        var onResize: (Int, Int) -> Void
        var onSendBytes: (Data) -> Void

        init(
            controller: TerminalController,
            isInteractive: Bool,
            onResize: @escaping (Int, Int) -> Void,
            onSendBytes: @escaping (Data) -> Void
        ) {
            self.controller = controller
            self.isInteractive = isInteractive
            self.onResize = onResize
            self.onSendBytes = onSendBytes
        }

        func sizeChanged(source: TerminalView, newCols: Int, newRows: Int) {
            guard newCols > 0, newRows > 0 else { return }
            DispatchQueue.main.async { [controller, onResize] in
                controller.latestGridSize = (newCols, newRows)
                onResize(newCols, newRows)
            }
        }

        func setTerminalTitle(source: TerminalView, title: String) {}
        func hostCurrentDirectoryUpdate(source: TerminalView, directory: String?) {}
        func scrolled(source: TerminalView, position: Double) {}
        func requestOpenLink(source: TerminalView, link: String, params: [String: String]) {}
        func rangeChanged(source: TerminalView, startY: Int, endY: Int) {}

        func clipboardCopy(source: TerminalView, content: Data) {
            if let str = String(data: content, encoding: .utf8) {
                UIPasteboard.general.string = str
            }
        }

        func send(source: TerminalView, data: ArraySlice<UInt8>) {
            guard isInteractive, !data.isEmpty else { return }
            onSendBytes(Data(data))
        }
    }
}
