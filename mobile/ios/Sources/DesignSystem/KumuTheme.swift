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

    /// Full-width call-to-action fill. A shallow top-to-bottom gradient keeps
    /// the large primary buttons from reading as flat, while staying on the
    /// same indigo hue as the rest of the app.
    static let ctaGradient = LinearGradient(
        colors: [
            Color(uiColor: UIColor { traits in
                traits.userInterfaceStyle == .dark
                    ? UIColor(hex: 0x7DB4FF)
                    : UIColor(hex: 0x6C84F5)
            }),
            Color(uiColor: UIColor { traits in
                traits.userInterfaceStyle == .dark
                    ? UIColor(hex: 0x4E86E8)
                    : UIColor(hex: 0x4B62DD)
            }),
        ],
        startPoint: .top,
        endPoint: .bottom
    )

    /// Foreground for filled accent/CTA surfaces. In dark mode those fills are
    /// light tints, so use dark text to keep contrast sufficient.
    static func ctaForeground(for colorScheme: ColorScheme) -> Color {
        colorScheme == .dark ? Color.black.opacity(0.85) : .white
    }

    /// Soft elevation used by floating cards on the connect screen.
    static let cardShadow = Color(
        uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor.black.withAlphaComponent(0.42)
                : UIColor.black.withAlphaComponent(0.07)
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

    private var color: Color {
        KumuTheme.statusColor(for: pane)
    }

    var body: some View {
        ZStack {
            // A quiet static halo marks the rows that need the user. The list
            // can hold dozens of rows, so permanently pulsing every dot would
            // keep the renderer busy forever and drain the battery.
            if pane.needsAttention {
                Circle()
                    .fill(color.opacity(0.22))
                    .frame(width: size * 1.9, height: size * 1.9)
            }
            Circle()
                .fill(color)
                .frame(width: size, height: size)
        }
        .frame(width: size * 1.9, height: size * 1.9)
        .accessibilityHidden(true)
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

extension Color {
    init(hex: UInt32, alpha: Double = 1.0) {
        self.init(uiColor: UIColor(hex: hex, alpha: CGFloat(alpha)))
    }
}
