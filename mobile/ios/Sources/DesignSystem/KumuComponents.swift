import SwiftUI

/// Shared card surface: opaque fill, hairline border, and a soft elevation
/// shadow. Used by the connect screen, inbox rows, and settings cards so
/// every surface reads as the same material.
struct KumuCardModifier: ViewModifier {
    var cornerRadius: CGFloat = 20
    var borderColor: Color = KumuTheme.border
    var shadowRadius: CGFloat = 14
    var shadowY: CGFloat = 6

    func body(content: Content) -> some View {
        content
            .background(
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .fill(KumuTheme.surface)
            )
            .overlay(
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .strokeBorder(borderColor, lineWidth: 1)
            )
            .shadow(color: KumuTheme.cardShadow, radius: shadowRadius, y: shadowY)
    }
}

extension View {
    func kumuCard(
        cornerRadius: CGFloat = 20,
        borderColor: Color = KumuTheme.border,
        shadowRadius: CGFloat = 14,
        shadowY: CGFloat = 6
    ) -> some View {
        modifier(
            KumuCardModifier(
                cornerRadius: cornerRadius,
                borderColor: borderColor,
                shadowRadius: shadowRadius,
                shadowY: shadowY
            )
        )
    }
}

/// Tinted rounded-square icon tile used as the leading glyph of rows and
/// cards across the app.
struct KumuIconBadge: View {
    let systemName: String
    var tint: Color = KumuTheme.accent
    var size: CGFloat = 40

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: size * 0.3, style: .continuous)
                .fill(tint.opacity(0.13))
                .frame(width: size, height: size)
            Image(systemName: systemName)
                .font(.system(size: size * 0.44, weight: .semibold))
                .foregroundStyle(tint)
        }
        .accessibilityHidden(true)
    }
}

/// Quiet press feedback shared by the large call-to-action buttons:
/// opacity only, never a scale or layout shift.
struct PressableButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .opacity(configuration.isPressed ? 0.86 : 1)
    }
}
