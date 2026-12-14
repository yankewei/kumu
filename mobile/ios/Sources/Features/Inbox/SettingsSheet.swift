import SwiftUI

struct SettingsSheet: View {
    @Bindable var appState: AppState
    @Environment(\.dismiss) private var dismiss
    @Environment(\.colorScheme) private var colorScheme
    @State private var showDisconnectConfirm = false
    @State private var showForgetConfirm = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 16) {
                    connectionCard
                    appearanceCard
                    dangerCard
                }
                .frame(maxWidth: 560)
                .frame(maxWidth: .infinity)
                .padding(.horizontal, 20)
                .padding(.top, 16)
                .padding(.bottom, 32)
            }
            .scrollDismissesKeyboard(.interactively)
            .background(KumuTheme.background.ignoresSafeArea())
            .navigationTitle("连接与设置")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("完成") { dismiss() }
                        .fontWeight(.semibold)
                }
            }
            .confirmationDialog("确定要断开与桌面端的连接吗？", isPresented: $showDisconnectConfirm, titleVisibility: .visible) {
                Button("断开连接", role: .destructive) {
                    Task {
                        await appState.disconnect(forgetPairing: false)
                        dismiss()
                    }
                }
                Button("取消", role: .cancel) {}
            }
            .confirmationDialog("断开并清除本机保存的配对令牌？下次需要重新扫码或粘贴链接。", isPresented: $showForgetConfirm, titleVisibility: .visible) {
                Button("断开并清除", role: .destructive) {
                    Task {
                        await appState.disconnect(forgetPairing: true)
                        dismiss()
                    }
                }
                Button("取消", role: .cancel) {}
            }
        }
    }

    // MARK: - Connection Card

    private var connectionCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            cardHeader(icon: "desktopcomputer", title: "桌面连接")

            HStack(spacing: 10) {
                Circle()
                    .fill(appState.isConnected ? KumuTheme.statusRunning : KumuTheme.statusPermission)
                    .frame(width: 9, height: 9)
                Text(statusText)
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(.primary)
                Spacer()
                if appState.isConnecting || appState.isReconnecting {
                    ProgressView().controlSize(.small)
                }
            }

            if let info = appState.hostInfo {
                detailRow(label: "主机", value: info.name)
                detailRow(label: "版本", value: "v\(info.version)")
            } else if !appState.lastHostName.isEmpty {
                detailRow(label: "主机", value: appState.lastHostName)
            }

            if let lan = appState.lanEndpoint {
                channelRow(icon: "wifi", title: "局域网", address: lan.displayAddress)
            }

            if let remote = appState.remoteEndpoint {
                channelRow(icon: "icloud", title: "外网中继", address: remote.displayAddress)
            }

            if !appState.isConnected {
                Button {
                    Haptics.lightTap()
                    Task { await appState.reconnectNow() }
                } label: {
                    HStack(spacing: 8) {
                        Image(systemName: "arrow.clockwise")
                            .font(.subheadline.weight(.semibold))
                        Text(appState.isReconnecting ? "正在重连…" : "立即重连")
                            .font(.subheadline.weight(.semibold))
                    }
                    .foregroundStyle(KumuTheme.ctaForeground(for: colorScheme))
                    .frame(maxWidth: .infinity)
                    .frame(minHeight: 46)
                    .background(Capsule().fill(KumuTheme.ctaGradient))
                    .shadow(color: KumuTheme.accent.opacity(0.22), radius: 12, y: 6)
                }
                .buttonStyle(PressableButtonStyle())
                .disabled(appState.isReconnecting)
            }
        }
        .padding(18)
        .kumuCard(cornerRadius: 22)
    }

    // MARK: - Appearance Card

    private var appearanceCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            cardHeader(icon: "paintpalette", title: "外观与终端")

            VStack(alignment: .leading, spacing: 8) {
                Text("外观主题")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                Picker("外观主题", selection: $appState.appearanceMode) {
                    ForEach(AppearanceMode.allCases) { mode in
                        Text(mode.title).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
            }

            VStack(alignment: .leading, spacing: 8) {
                Stepper(value: $appState.terminalFontSize, in: 9...20, step: 1) {
                    HStack {
                        Text("终端字号")
                            .font(.subheadline)
                        Spacer()
                        Text("\(Int(appState.terminalFontSize)) pt")
                            .font(.subheadline.monospacedDigit().weight(.medium))
                            .foregroundStyle(.secondary)
                    }
                }

                Text("$ claude --status  ✓ ready (120×38)")
                    .font(.system(size: appState.terminalFontSize, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 9)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        KumuTheme.secondarySurface,
                        in: RoundedRectangle(cornerRadius: 10, style: .continuous)
                    )
            }
        }
        .padding(18)
        .kumuCard(cornerRadius: 22)
    }

    // MARK: - Danger Card

    private var dangerCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            cardHeader(icon: "exclamationmark.triangle", title: "连接管理", tint: KumuTheme.statusFailed)

            dangerButton(title: "断开连接", systemImage: "rectangle.portrait.and.arrow.right") {
                showDisconnectConfirm = true
            }

            dangerButton(title: "断开并清除配对令牌", systemImage: "trash") {
                showForgetConfirm = true
            }

            Text("「断开连接」会保留主机信息，方便下次一键重连；「清除配对令牌」会从本机钥匙串移除 Token。")
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(18)
        .kumuCard(cornerRadius: 22)
    }

    private func dangerButton(
        title: String,
        systemImage: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(role: .destructive) {
            Haptics.lightTap()
            action()
        } label: {
            HStack(spacing: 10) {
                Image(systemName: systemImage)
                    .font(.subheadline.weight(.semibold))
                Text(title)
                    .font(.subheadline.weight(.medium))
                Spacer()
                Image(systemName: "chevron.right")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.tertiary)
            }
            .foregroundStyle(KumuTheme.statusFailed)
            .padding(.horizontal, 14)
            .padding(.vertical, 12)
            .background(
                KumuTheme.statusFailed.opacity(0.09),
                in: RoundedRectangle(cornerRadius: 13, style: .continuous)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 13, style: .continuous)
                    .strokeBorder(KumuTheme.statusFailed.opacity(0.18), lineWidth: 1)
            )
        }
        .buttonStyle(.plain)
    }

    // MARK: - Pieces

    private func cardHeader(icon: String, title: String, tint: Color = KumuTheme.accent) -> some View {
        HStack(spacing: 8) {
            KumuIconBadge(systemName: icon, tint: tint, size: 30)
            Text(title)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(.primary)
            Spacer()
        }
    }

    private func detailRow(label: String, value: String) -> some View {
        HStack(alignment: .firstTextBaseline) {
            Text(label)
                .font(.subheadline)
                .foregroundStyle(.secondary)
            Spacer()
            Text(value)
                .font(.subheadline.weight(.medium))
                .foregroundStyle(.primary)
                .lineLimit(1)
        }
    }

    private func channelRow(icon: String, title: String, address: String) -> some View {
        HStack(spacing: 12) {
            KumuIconBadge(systemName: icon, tint: .secondary, size: 34)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(.primary)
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

    private var statusText: String {
        if appState.isConnected {
            if let route = appState.activeRoute {
                return "已连接 · \(route.displayName)"
            }
            return "已连接"
        }
        if appState.isReconnecting { return "正在重连…" }
        return "已断开"
    }
}
