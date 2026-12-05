import SwiftUI
import UIKit

/// Appearance preference persisted across launches.
enum AppearanceMode: String, CaseIterable, Identifiable {
    case system
    case light
    case dark

    var id: String { rawValue }

    var title: String {
        switch self {
        case .system: return "跟随系统"
        case .light: return "浅色"
        case .dark: return "深色"
        }
    }

    var colorScheme: ColorScheme? {
        switch self {
        case .system: return nil
        case .light: return .light
        case .dark: return .dark
        }
    }
}

/// Visual tokens aligned with Kumu Desktop's `themes/light.json` and `themes/dark.json`.
enum KumuTheme {
    // MARK: - Adaptive Surface & Accent Colors

    static let background = Color(
        uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(hex: 0x22252B)
                : UIColor(hex: 0xF9F9F8)
        }
    )

    static let surface = Color(
        uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(hex: 0x262931)
                : UIColor(hex: 0xFFFFFF)
        }
    )

    static let secondarySurface = Color(
        uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(hex: 0x2C313B)
                : UIColor(hex: 0xF0F0EE)
        }
    )

    static let border = Color(
        uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(hex: 0x30343D)
                : UIColor(hex: 0xE4E4E1)
        }
    )

    static let accent = Color(
        uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(hex: 0x62ADEF)
                : UIColor(hex: 0x5570E0)
        }
    )

    static let primaryButton = Color(
        uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(hex: 0x62ADEF)
                : UIColor(hex: 0x5570E0)
        }
    )

    // MARK: - Semantic Status Colors (High-contrast in both Light & Dark)

    static let statusPermission = Color(
        uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(hex: 0xF09B4B)
                : UIColor(hex: 0xC8640A)
        }
    )

    static let statusInput = Color(
        uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(hex: 0xE5C07B)
                : UIColor(hex: 0xA67008)
        }
    )

    static let statusFailed = Color(
        uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(hex: 0xE06C75)
                : UIColor(hex: 0xC93B44)
        }
    )

    static let statusRunning = Color(
        uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(hex: 0x98C379)
                : UIColor(hex: 0x2E8540)
        }
    )

    static let statusCompleted = Color(
        uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(hex: 0x62ADEF)
                : UIColor(hex: 0x4562D6)
        }
    )

    static let statusIdle = Color.secondary

    static func statusColor(for pane: PaneSummary) -> Color {
        if pane.exited { return .gray }
        switch pane.state {
        case "waiting":
            return pane.attention == "permission" ? statusPermission : statusInput
        case "failed":
            return statusFailed
        case "running":
            return statusRunning
        case "completed":
            return statusCompleted
        default:
            return statusIdle
        }
    }

    // MARK: - Terminal Canvas Colors

    static func terminalBackground(for style: UIUserInterfaceStyle) -> UIColor {
        style == .dark ? UIColor(hex: 0x1E2127) : UIColor(hex: 0xFFFFFF)
    }

    static func terminalForeground(for style: UIUserInterfaceStyle) -> UIColor {
        style == .dark ? UIColor(hex: 0xD7DADF) : UIColor(hex: 0x1C1C1E)
    }

    static func terminalCaret(for style: UIUserInterfaceStyle) -> UIColor {
        style == .dark ? UIColor(hex: 0x62ADEF) : UIColor(hex: 0x5570E0)
    }
}

// MARK: - Haptics

@MainActor
enum Haptics {
    static func lightTap() {
        let generator = UIImpactFeedbackGenerator(style: .light)
        generator.impactOccurred()
    }

    static func mediumTap() {
        let generator = UIImpactFeedbackGenerator(style: .medium)
        generator.impactOccurred()
    }

    static func selection() {
        let generator = UISelectionFeedbackGenerator()
        generator.selectionChanged()
    }

    static func success() {
        let generator = UINotificationFeedbackGenerator()
        generator.notificationOccurred(.success)
    }

    static func warning() {
        let generator = UINotificationFeedbackGenerator()
        generator.notificationOccurred(.warning)
    }

    static func error() {
        let generator = UINotificationFeedbackGenerator()
        generator.notificationOccurred(.error)
    }
}

// MARK: - Reusable Status Components

struct StatusDot: View {
    let pane: PaneSummary
    var size: CGFloat = 8
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var isPulsing = false

    private var color: Color {
        KumuTheme.statusColor(for: pane)
    }

    private var shouldPulse: Bool {
        !pane.exited && (pane.state == "running" || pane.state == "waiting") && !reduceMotion
    }

    var body: some View {
        ZStack {
            if shouldPulse {
                Circle()
                    .fill(color.opacity(0.35))
                    .frame(width: size * 1.9, height: size * 1.9)
                    .scaleEffect(isPulsing ? 1.15 : 0.7)
                    .opacity(isPulsing ? 0.0 : 0.85)
                    .animation(
                        .easeOut(duration: 1.5).repeatForever(autoreverses: false),
                        value: isPulsing
                    )
            }
            Circle()
                .fill(color)
                .frame(width: size, height: size)
        }
        .frame(width: size * 1.9, height: size * 1.9)
        .onAppear {
            if shouldPulse {
                isPulsing = true
            }
        }
        .onChange(of: shouldPulse) { _, active in
            isPulsing = active
        }
    }
}

struct StatusBadge: View {
    let pane: PaneSummary

    var body: some View {
        let color = KumuTheme.statusColor(for: pane)
        Text(pane.statusLabel)
            .font(.caption2.weight(.semibold))
            .foregroundStyle(color)
            .padding(.horizontal, 8)
            .padding(.vertical, 3.5)
            .background(color.opacity(0.14), in: Capsule())
            .fixedSize()
    }
}

// MARK: - UIColor Hex Helper

extension UIColor {
    convenience init(hex: UInt32, alpha: CGFloat = 1.0) {
        let r = CGFloat((hex >> 16) & 0xFF) / 255.0
        let g = CGFloat((hex >> 8) & 0xFF) / 255.0
        let b = CGFloat(hex & 0xFF) / 255.0
        self.init(red: r, green: g, blue: b, alpha: alpha)
    }
}
