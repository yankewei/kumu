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


/// Tinted icon tile + title + address row shared by connect and settings cards.
struct KumuChannelRow: View {
    let icon: String
    let title: String
    let address: String
    var preferred: Bool? = nil

    private var isPreferred: Bool { preferred == true }

    var body: some View {
        HStack(spacing: 12) {
            KumuIconBadge(
                systemName: icon,
                tint: isPreferred ? KumuTheme.accent : .secondary,
                size: 34
            )
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(title)
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(.primary)
                    if isPreferred {
                        Text("优先")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(KumuTheme.accent)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1.5)
                            .background(KumuTheme.accent.opacity(0.12), in: Capsule())
                    }
                }
                Text(address)
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .background(
            KumuTheme.secondarySurface.opacity(0.65),
            in: RoundedRectangle(cornerRadius: 14, style: .continuous)
        )
    }
}

/// Destructive/warning banner with an optional dismiss button.
struct KumuErrorBanner: View {
    let message: String
    var tint: Color = KumuTheme.statusFailed
    var onDismiss: (() -> Void)? = nil

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(tint)
                .font(.subheadline)
                .padding(.top, 1)
            Text(message)
                .font(.footnote)
                .foregroundStyle(.primary)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 4)
            if let onDismiss {
                Button(action: onDismiss) {
                    Image(systemName: "xmark")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                        .frame(width: 24, height: 24)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("关闭错误提示")
            }
        }
        .padding(14)
        .background(
            tint.opacity(0.1),
            in: RoundedRectangle(cornerRadius: 16, style: .continuous)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .strokeBorder(tint.opacity(0.22), lineWidth: 1)
        )
    }
}


/// Shared gradient call-to-action button with loading and disabled states.
struct KumuPrimaryButton: View {
    let title: String
    var systemImage: String? = nil
    var isLoading: Bool = false
    var loadingTitle: String = "正在连接…"
    var isEnabled: Bool = true
    var minHeight: CGFloat = 54
    var showsOverlay: Bool = true
    var shadowRadius: CGFloat = 16
    var shadowY: CGFloat = 8
    let action: () -> Void

    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        Button {
            Haptics.lightTap()
            action()
        } label: {
            HStack(spacing: 9) {
                if isLoading {
                    ProgressView()
                        .tint(isEnabled ? KumuTheme.ctaForeground(for: colorScheme) : .secondary)
                    Text(loadingTitle)
                        .font(.body.weight(.semibold))
                } else {
                    if let systemImage {
                        Image(systemName: systemImage)
                            .font(.system(size: 18, weight: .semibold))
                    }
                    Text(title)
                        .font(.body.weight(.semibold))
                }
            }
            .foregroundStyle(isEnabled ? KumuTheme.ctaForeground(for: colorScheme) : Color.secondary)
            .frame(maxWidth: .infinity)
            .frame(minHeight: minHeight)
            .background {
                Capsule().fill(
                    isEnabled ? AnyShapeStyle(KumuTheme.ctaGradient) : AnyShapeStyle(KumuTheme.secondarySurface)
                )
            }
            .overlay {
                if showsOverlay {
                    Capsule().strokeBorder(
                        Color.white.opacity(isEnabled ? 0.16 : 0),
                        lineWidth: 1
                    )
                }
            }
            .shadow(
                color: isEnabled ? KumuTheme.accent.opacity(colorScheme == .dark ? 0.34 : 0.24) : .clear,
                radius: shadowRadius,
                y: shadowY
            )
            .opacity(isLoading ? 0.85 : 1)
        }
        .buttonStyle(PressableButtonStyle())
        .disabled(!isEnabled || isLoading)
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
