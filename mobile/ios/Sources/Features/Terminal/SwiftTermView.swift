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

    func resetForReattach() {
        pendingChunks.removeAll()
        clearScreen()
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

    var isTerminalFirstResponder: Bool {
        view?.isFirstResponder ?? false
    }
}

struct SwiftTermView: UIViewRepresentable {
    let controller: TerminalController
    let fontSize: CGFloat
    let colorScheme: ColorScheme
    let isInteractive: Bool
    let onResize: (Int, Int) -> Void
    let onSendBytes: (Data) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(
            controller: controller,
            isInteractive: isInteractive,
            colorScheme: colorScheme,
            onResize: onResize,
            onSendBytes: onSendBytes
        )
    }

    func makeUIView(context: Context) -> TerminalView {
        let tv = TerminalView(frame: .zero)
        tv.terminalDelegate = context.coordinator
        tv.font = UIFont.monospacedSystemFont(ofSize: fontSize, weight: .regular)
        // Do NOT set `tv.backgroundColor`: SwiftTerm relies on `isOpaque = false`
        // + `layer.backgroundColor` so `context.clear(dirtyRect)` stays transparent
        // instead of clearing an opaque backing store to black.
        tv.isOpaque = false
        tv.inputAccessoryView = nil
        tv.isUserInteractionEnabled = true
        applyTheme(to: tv, scheme: colorScheme)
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

        if context.coordinator.colorScheme != colorScheme {
            context.coordinator.colorScheme = colorScheme
            applyTheme(to: uiView, scheme: colorScheme)
            uiView.setNeedsDisplay()
        }
    }

    private func applyTheme(to tv: TerminalView, scheme: ColorScheme) {
        let style: UIUserInterfaceStyle = scheme == .dark ? .dark : .light
        let bg = KumuTheme.terminalBackground(for: style)
        tv.nativeBackgroundColor = bg
        tv.nativeForegroundColor = KumuTheme.terminalForeground(for: style)
        tv.caretColor = KumuTheme.terminalCaret(for: style)
        tv.layer.backgroundColor = bg.cgColor
        tv.installColors(scheme == .dark ? Self.darkAnsiPalette : Self.lightAnsiPalette)
    }

    private static let lightAnsiPalette: [SwiftTerm.Color] = [
        rgb(0x1C, 0x1C, 0x1E), // black
        rgb(0xC9, 0x2A, 0x2A), // red
        rgb(0x2B, 0x8A, 0x3E), // green
        rgb(0xB0, 0x72, 0x19), // yellow
        rgb(0x18, 0x64, 0xAB), // blue
        rgb(0x86, 0x2E, 0x9C), // magenta
        rgb(0x0B, 0x72, 0x85), // cyan
        rgb(0x6C, 0x75, 0x7D), // white (muted gray on white bg)
        rgb(0x49, 0x50, 0x57), // bright black
        rgb(0xE0, 0x31, 0x31), // bright red
        rgb(0x2F, 0x9E, 0x44), // bright green
        rgb(0xC8, 0x7D, 0x0A), // bright yellow
        rgb(0x1C, 0x7E, 0xD6), // bright blue
        rgb(0xAE, 0x3E, 0xC9), // bright magenta
        rgb(0x10, 0x98, 0xAD), // bright cyan
        rgb(0x11, 0x11, 0x11), // bright white (dark ink on white bg)
    ]

    /// Aligned with Kumu Desktop's `themes/dark.json`.
    private static let darkAnsiPalette: [SwiftTerm.Color] = [
        rgb(0x2C, 0x31, 0x3B), // black
        rgb(0xE0, 0x6C, 0x75), // red
        rgb(0x98, 0xC3, 0x79), // green
        rgb(0xE5, 0xC0, 0x7B), // yellow
        rgb(0x62, 0xAD, 0xEF), // blue
        rgb(0xBC, 0x74, 0xD2), // magenta
        rgb(0x56, 0xB6, 0xC2), // cyan
        rgb(0xB8, 0xBE, 0xC8), // white
        rgb(0x63, 0x6A, 0x75), // bright black
        rgb(0xEF, 0x8A, 0x92), // bright red
        rgb(0xB0, 0xDD, 0x97), // bright green
        rgb(0xF2, 0xCF, 0x9C), // bright yellow
        rgb(0x7F, 0xC2, 0xFF), // bright blue
        rgb(0xD0, 0x9C, 0xE0), // bright magenta
        rgb(0x7F, 0xD0, 0xDA), // bright cyan
        rgb(0xEB, 0xEE, 0xF2), // bright white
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
        var colorScheme: ColorScheme
        var onResize: (Int, Int) -> Void
        var onSendBytes: (Data) -> Void

        init(
            controller: TerminalController,
            isInteractive: Bool,
            colorScheme: ColorScheme,
            onResize: @escaping (Int, Int) -> Void,
            onSendBytes: @escaping (Data) -> Void
        ) {
            self.controller = controller
            self.isInteractive = isInteractive
            self.colorScheme = colorScheme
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
