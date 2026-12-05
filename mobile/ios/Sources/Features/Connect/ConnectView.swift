import SwiftUI
import UIKit

struct ConnectView: View {
    @Bindable var appState: AppState
    @State private var showScanner = false
    @State private var showManual = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 20) {
                    heroHeader
                        .padding(.top, 24)

                    if appState.canQuickReconnect {
                        lastHostCard
                    }

                    primaryActionsCard

                    if let error = appState.connectionError {
                        errorBanner(error)
                    }

                    manualSection
                }
                .padding(.horizontal, 20)
                .padding(.bottom, 32)
            }
            .background(KumuTheme.background.ignoresSafeArea())
            .scrollDismissesKeyboard(.interactively)
            .navigationBarTitleDisplayMode(.inline)
            .sheet(isPresented: $showScanner) {
                QRScannerSheet { code in
                    Task { await appState.connect(with: code) }
                }
            }
        }
    }

    private var heroHeader: some View {
        VStack(spacing: 12) {
            ZStack {
                RoundedRectangle(cornerRadius: 20, style: .continuous)
                    .fill(KumuTheme.accent.opacity(0.14))
                    .frame(width: 68, height: 68)
                Image(systemName: "terminal.fill")
                    .font(.system(size: 30, weight: .semibold))
                    .foregroundStyle(KumuTheme.accent)
            }

            VStack(spacing: 4) {
                Text("Kumu")
                    .font(.title.bold())
                    .foregroundStyle(.primary)
                Text("局域网直连或外网安全访问家里的 Kumu，随时响应 Agent")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
            }
        }
    }

    private var lastHostCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                Image(systemName: "desktopcomputer")
                    .font(.title3)
                    .foregroundStyle(KumuTheme.accent)
                    .frame(width: 36, height: 36)
                    .background(KumuTheme.accent.opacity(0.12), in: RoundedRectangle(cornerRadius: 10, style: .continuous))

                VStack(alignment: .leading, spacing: 2) {
                    Text(appState.lastHostName.isEmpty ? "上次连接的主机" : appState.lastHostName)
                        .font(.subheadline.weight(.semibold))
                        .lineLimit(1)
                    Text(appState.savedAddressSummary)
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }

                Spacer(minLength: 8)

                Button {
                    Haptics.lightTap()
                    Task { await appState.connect() }
                } label: {
                    if appState.isConnecting {
                        ProgressView()
                            .controlSize(.small)
                            .frame(minWidth: 56)
                    } else {
                        Text("重连")
                            .font(.subheadline.weight(.semibold))
                            .frame(minWidth: 56)
                    }
                }
                .buttonStyle(.borderedProminent)
                .tint(KumuTheme.primaryButton)
                .controlSize(.small)
                .disabled(appState.isConnecting)
            }
        }
        .padding(14)
        .background(KumuTheme.surface, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .strokeBorder(KumuTheme.border, lineWidth: 1)
        )
    }

    private var primaryActionsCard: some View {
        VStack(spacing: 12) {
            Button {
                Haptics.lightTap()
                showScanner = true
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: "qrcode.viewfinder")
                        .font(.body.weight(.semibold))
                    Text("扫码连接")
                        .font(.body.weight(.semibold))
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 14)
                .foregroundStyle(.white)
                .background(KumuTheme.primaryButton, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            }
            .buttonStyle(.plain)
            .disabled(appState.isConnecting)

            Button {
                Haptics.lightTap()
                pasteAndConnect()
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: "doc.on.clipboard")
                        .font(.subheadline.weight(.medium))
                    Text("粘贴配对链接")
                        .font(.subheadline.weight(.medium))
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 12)
                .foregroundStyle(.primary)
                .background(KumuTheme.secondarySurface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            }
            .buttonStyle(.plain)
            .disabled(appState.isConnecting)

            Text("在桌面端 Kumu 左侧栏右下角点击手机图标，即可展示二维码或复制配对链接。")
                .font(.caption)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .padding(.top, 2)
        }
        .padding(16)
        .background(KumuTheme.surface, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .strokeBorder(KumuTheme.border, lineWidth: 1)
        )
    }

    private func errorBanner(_ message: String) -> some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(KumuTheme.statusFailed)
                .font(.subheadline)
            Text(message)
                .font(.footnote)
                .foregroundStyle(.primary)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
        }
        .padding(12)
        .background(KumuTheme.statusFailed.opacity(0.12), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(KumuTheme.statusFailed.opacity(0.28), lineWidth: 1)
        )
    }

    private var manualSection: some View {
        DisclosureGroup(isExpanded: $showManual) {
            VStack(spacing: 12) {
                Divider()
                    .padding(.top, 4)

                manualRow(label: "局域网") {
                    TextField("192.168.x.x（选填）", text: $appState.host)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                }

                Divider()

                manualRow(label: "端口") {
                    TextField("9876", text: $appState.portText)
                        .keyboardType(.numberPad)
                }

                Divider()

                manualRow(label: "Token") {
                    SecureField("局域网配对令牌", text: $appState.token)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                }

                Divider()

                manualRow(label: "外网") {
                    TextField("https://kumu.yourdomain.com（选填）", text: $appState.remoteURLText)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                }

                Divider()

                manualRow(label: "外网码") {
                    SecureField("外网 Token（独立于局域网）", text: $appState.remoteToken)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                }

                let canSubmitManual = (appState.lanEndpoint != nil && !appState.token.isEmpty)
                    || (appState.remoteEndpoint != nil && !appState.effectiveRemoteToken.isEmpty)

                Button {
                    Haptics.lightTap()
                    Task { await appState.connect() }
                } label: {
                    HStack(spacing: 8) {
                        if appState.isConnecting {
                            ProgressView()
                                .controlSize(.small)
                            Text("正在连接…")
                        } else {
                            Text("连接")
                                .fontWeight(.semibold)
                        }
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 11)
                    .foregroundStyle(canSubmitManual ? Color.white : Color.secondary)
                    .background(
                        canSubmitManual ? KumuTheme.primaryButton : KumuTheme.secondarySurface,
                        in: RoundedRectangle(cornerRadius: 10, style: .continuous)
                    )
                }
                .buttonStyle(.plain)
                .disabled(appState.isConnecting || !canSubmitManual)
                .padding(.top, 4)
            }
            .padding(.top, 8)
        } label: {
            Label("手动连接", systemImage: "slider.horizontal.3")
                .font(.subheadline.weight(.medium))
                .foregroundStyle(.secondary)
        }
        .padding(16)
        .background(KumuTheme.surface, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .strokeBorder(KumuTheme.border, lineWidth: 1)
        )
    }

    private func manualRow<Field: View>(label: String, @ViewBuilder field: () -> Field) -> some View {
        HStack(spacing: 12) {
            Text(label)
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .frame(width: 52, alignment: .leading)
            field()
                .font(.subheadline.monospaced())
        }
    }

    private func pasteAndConnect() {
        guard let clip = UIPasteboard.general.string, !clip.isEmpty else {
            appState.connectionError = "剪贴板为空，请先在桌面端复制配对链接。"
            Haptics.warning()
            return
        }
        Task { await appState.connect(with: clip) }
    }
}
