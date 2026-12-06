import SwiftUI
import UIKit

struct ConnectView: View {
    @Bindable var appState: AppState
    @State private var showScanner = false
    @State private var showManualSheet = false
    @State private var manualInitialTab: ManualConnectTab = .remote

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 20) {
                    if appState.canQuickReconnect {
                        compactHeader
                            .padding(.top, 16)

                        savedHostCard

                        if let error = appState.connectionError {
                            errorBanner(error)
                        }

                        secondaryActionBar
                    } else {
                        onboardingHeader
                            .padding(.top, 28)

                        onboardingActionsCard

                        if let error = appState.connectionError {
                            errorBanner(error)
                        }

                        desktopGuideCard
                    }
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
            .sheet(isPresented: $showManualSheet) {
                ManualConnectSheet(
                    appState: appState,
                    initialTab: manualInitialTab
                )
            }
        }
    }

    // MARK: - Headers

    private var compactHeader: some View {
        HStack(spacing: 12) {
            brandBadge(size: 44, iconSize: 20, cornerRadius: 13)

            VStack(alignment: .leading, spacing: 2) {
                Text("Kumu")
                    .font(.title2.bold())
                    .foregroundStyle(.primary)
                Text("随时随地接入桌面端终端与 Agent")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            Spacer(minLength: 0)
        }
        .padding(.horizontal, 2)
    }

    private var onboardingHeader: some View {
        VStack(spacing: 14) {
            brandBadge(size: 72, iconSize: 32, cornerRadius: 22)

            VStack(spacing: 6) {
                Text("Kumu")
                    .font(.largeTitle.bold())
                    .foregroundStyle(.primary)
                Text("远程查看终端、审批 Agent 与阅读产物")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
            }

            HStack(spacing: 8) {
                capabilityPill(icon: "wifi", label: "局域网直连")
                capabilityPill(icon: "icloud", label: "外网中继")
            }
            .padding(.top, 2)
        }
    }

    private func brandBadge(size: CGFloat, iconSize: CGFloat, cornerRadius: CGFloat) -> some View {
        ZStack {
            RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                .fill(
                    LinearGradient(
                        colors: [
                            KumuTheme.accent.opacity(0.22),
                            KumuTheme.accent.opacity(0.08),
                        ],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    )
                )
                .frame(width: size, height: size)
                .overlay(
                    RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                        .strokeBorder(KumuTheme.accent.opacity(0.22), lineWidth: 1)
                )
            Image(systemName: "terminal.fill")
                .font(.system(size: iconSize, weight: .semibold))
                .foregroundStyle(KumuTheme.accent)
        }
    }

    private func capabilityPill(icon: String, label: String) -> some View {
        HStack(spacing: 5) {
            Image(systemName: icon)
                .font(.caption2.weight(.semibold))
                .foregroundStyle(KumuTheme.accent)
            Text(label)
                .font(.caption.weight(.medium))
                .foregroundStyle(.secondary)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 5)
        .background(KumuTheme.surface, in: Capsule())
        .overlay(
            Capsule()
                .strokeBorder(KumuTheme.border, lineWidth: 1)
        )
    }

    // MARK: - Saved Host Card (Returning Users)

    private var savedHostCard: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 12) {
                ZStack {
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .fill(KumuTheme.accent.opacity(0.12))
                        .frame(width: 44, height: 44)
                    Image(systemName: "desktopcomputer")
                        .font(.title3.weight(.medium))
                        .foregroundStyle(KumuTheme.accent)
                }

                VStack(alignment: .leading, spacing: 3) {
                    Text(appState.lastHostName.isEmpty ? "已配对的 Mac" : appState.lastHostName)
                        .font(.headline)
                        .foregroundStyle(.primary)
                        .lineLimit(1)

                    Text(routeSummaryText)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }

                Spacer(minLength: 8)

                Button {
                    Haptics.lightTap()
                    openManualSheet()
                } label: {
                    Image(systemName: "slider.horizontal.3")
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(.secondary)
                        .frame(width: 34, height: 34)
                        .background(KumuTheme.secondarySurface, in: Circle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("编辑连接配置")
            }

            VStack(spacing: 8) {
                if let remote = appState.remoteEndpoint, appState.hasRemoteCredentials {
                    endpointRow(
                        icon: "icloud",
                        title: "外网中继",
                        address: remote.displayAddress,
                        isPreferred: appState.preferredConnectRoute == .remote
                    )
                }

                if let lan = appState.lanEndpoint, appState.hasLanCredentials {
                    endpointRow(
                        icon: "wifi",
                        title: "局域网",
                        address: lan.displayAddress,
                        isPreferred: appState.preferredConnectRoute == .lan
                    )
                }
            }

            Button {
                Haptics.lightTap()
                Task { await appState.connect() }
            } label: {
                HStack(spacing: 8) {
                    if appState.isConnecting {
                        ProgressView()
                            .tint(.white)
                            .controlSize(.small)
                        Text("正在连接…")
                            .font(.body.weight(.semibold))
                    } else {
                        Image(systemName: "bolt.fill")
                            .font(.subheadline.weight(.semibold))
                        Text(connectButtonTitle)
                            .font(.body.weight(.semibold))
                    }
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 14)
                .foregroundStyle(.white)
                .background(KumuTheme.primaryButton, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            }
            .buttonStyle(.plain)
            .disabled(appState.isConnecting)
        }
        .padding(16)
        .background(KumuTheme.surface, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 18, style: .continuous)
                .strokeBorder(KumuTheme.border, lineWidth: 1)
        )
    }

    private func endpointRow(
        icon: String,
        title: String,
        address: String,
        isPreferred: Bool
    ) -> some View {
        HStack(spacing: 10) {
            Image(systemName: icon)
                .font(.footnote.weight(.semibold))
                .foregroundStyle(isPreferred ? KumuTheme.accent : .secondary)
                .frame(width: 20)

            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(title)
                        .font(.caption.weight(.semibold))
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
        .padding(.vertical, 10)
        .background(KumuTheme.secondarySurface.opacity(0.75), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }

    private var routeSummaryText: String {
        switch (appState.hasLanCredentials, appState.hasRemoteCredentials) {
        case (true, true):
            return appState.isCellularNetwork ? "蜂窝网络 · 将优先通过外网连接" : "内外网双通道 · 自动选路"
        case (false, true):
            return "外网中继通道"
        case (true, false):
            return "仅局域网通道"
        case (false, false):
            return "未配置可用通道"
        }
    }

    private var connectButtonTitle: String {
        switch appState.preferredConnectRoute {
        case .remote:
            return "通过外网连接"
        case .lan:
            return "立即连接"
        case nil:
            return "连接"
        }
    }

    private var secondaryActionBar: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("更换或重新配对")
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
                .padding(.horizontal, 4)

            HStack(spacing: 10) {
                compactActionButton(icon: "qrcode.viewfinder", title: "重新扫码") {
                    showScanner = true
                }

                compactActionButton(icon: "doc.on.clipboard", title: "粘贴链接") {
                    pasteAndConnect()
                }

                compactActionButton(icon: "slider.horizontal.3", title: "手动配置") {
                    openManualSheet()
                }
            }
        }
    }

    private func compactActionButton(
        icon: String,
        title: String,
        action: @escaping () -> Void
    ) -> some View {
        Button {
            Haptics.lightTap()
            action()
        } label: {
            VStack(spacing: 6) {
                Image(systemName: icon)
                    .font(.body.weight(.medium))
                    .foregroundStyle(KumuTheme.accent)
                Text(title)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.primary)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 12)
            .background(KumuTheme.surface, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .strokeBorder(KumuTheme.border, lineWidth: 1)
            )
        }
        .buttonStyle(.plain)
        .disabled(appState.isConnecting)
    }

    // MARK: - Onboarding Card (First-Time Users)

    private var onboardingActionsCard: some View {
        VStack(spacing: 12) {
            Button {
                Haptics.lightTap()
                showScanner = true
            } label: {
                HStack(spacing: 8) {
                    if appState.isConnecting {
                        ProgressView()
                            .tint(.white)
                            .controlSize(.small)
                        Text("正在连接…")
                            .font(.body.weight(.semibold))
                    } else {
                        Image(systemName: "qrcode.viewfinder")
                            .font(.body.weight(.semibold))
                        Text("扫码配对")
                            .font(.body.weight(.semibold))
                    }
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 15)
                .foregroundStyle(.white)
                .background(KumuTheme.primaryButton, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            }
            .buttonStyle(.plain)
            .disabled(appState.isConnecting)

            HStack(spacing: 10) {
                Button {
                    Haptics.lightTap()
                    pasteAndConnect()
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "doc.on.clipboard")
                            .font(.subheadline.weight(.medium))
                        Text("粘贴链接")
                            .font(.subheadline.weight(.medium))
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 12)
                    .foregroundStyle(.primary)
                    .background(KumuTheme.secondarySurface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                }
                .buttonStyle(.plain)
                .disabled(appState.isConnecting)

                Button {
                    Haptics.lightTap()
                    openManualSheet()
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "slider.horizontal.3")
                            .font(.subheadline.weight(.medium))
                        Text("手动配置")
                            .font(.subheadline.weight(.medium))
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 12)
                    .foregroundStyle(.primary)
                    .background(KumuTheme.secondarySurface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                }
                .buttonStyle(.plain)
                .disabled(appState.isConnecting)
            }
        }
        .padding(16)
        .background(KumuTheme.surface, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 18, style: .continuous)
                .strokeBorder(KumuTheme.border, lineWidth: 1)
        )
    }

    private var desktopGuideCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("如何配对桌面端")
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)

            guideStepRow(
                step: "1",
                title: "打开桌面端「手机连接」",
                detail: "点击 Kumu 左侧栏右下角的手机图标，会自动生成内外网双通道二维码。"
            )

            guideStepRow(
                step: "2",
                title: "扫码或复制配对链接",
                detail: "扫码一次即可在局域网直连与外网中继间自动切换，无需手动配置。"
            )
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(KumuTheme.surface, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .strokeBorder(KumuTheme.border, lineWidth: 1)
        )
    }

    private func guideStepRow(step: String, title: String, detail: String) -> some View {
        HStack(alignment: .top, spacing: 10) {
            Text(step)
                .font(.caption2.weight(.bold))
                .foregroundStyle(KumuTheme.accent)
                .frame(width: 20, height: 20)
                .background(KumuTheme.accent.opacity(0.12), in: Circle())
                .padding(.top, 1)

            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(.primary)
                Text(detail)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    // MARK: - Error Banner

    private func errorBanner(_ message: String) -> some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(KumuTheme.statusFailed)
                .font(.subheadline)
                .padding(.top, 1)

            Text(message)
                .font(.footnote)
                .foregroundStyle(.primary)
                .fixedSize(horizontal: false, vertical: true)

            Spacer(minLength: 4)

            Button {
                appState.connectionError = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                    .frame(width: 24, height: 24)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("关闭错误提示")
        }
        .padding(12)
        .background(KumuTheme.statusFailed.opacity(0.12), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .strokeBorder(KumuTheme.statusFailed.opacity(0.28), lineWidth: 1)
        )
    }

    // MARK: - Actions

    private func openManualSheet() {
        if appState.hasRemoteCredentials || !appState.hasLanCredentials {
            manualInitialTab = .remote
        } else {
            manualInitialTab = .lan
        }
        showManualSheet = true
    }

    private func pasteAndConnect() {
        guard let clip = UIPasteboard.general.string?.trimmingCharacters(in: .whitespacesAndNewlines),
              !clip.isEmpty else {
            appState.connectionError = "剪贴板为空，请先在桌面端点击「复制链接」。"
            Haptics.warning()
            return
        }
        Task { await appState.connect(with: clip) }
    }
}

// MARK: - Manual Connect Sheet

private enum ManualConnectTab: String, CaseIterable, Identifiable {
    case remote
    case lan

    var id: String { rawValue }

    var title: String {
        switch self {
        case .remote: return "外网中继"
        case .lan: return "局域网直连"
        }
    }
}

private struct ManualConnectSheet: View {
    @Bindable var appState: AppState
    @Environment(\.dismiss) private var dismiss

    @State private var selectedTab: ManualConnectTab
    @State private var draftRemoteURL: String
    @State private var draftRemoteToken: String
    @State private var draftHost: String
    @State private var draftPortText: String
    @State private var draftLanToken: String
    @State private var revealRemoteToken = false
    @State private var revealLanToken = false
    @State private var importFeedback: String?

    init(appState: AppState, initialTab: ManualConnectTab) {
        self.appState = appState
        self._selectedTab = State(initialValue: initialTab)
        self._draftRemoteURL = State(initialValue: appState.remoteURLText)
        self._draftRemoteToken = State(initialValue: appState.remoteToken)
        self._draftHost = State(initialValue: appState.host)
        self._draftPortText = State(initialValue: appState.portText)
        self._draftLanToken = State(initialValue: appState.token)
    }

    private var hasDraftLan: Bool {
        let trimmedHost = draftHost.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedToken = draftLanToken.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedHost.isEmpty,
              !trimmedToken.isEmpty,
              let port = Int(draftPortText.trimmingCharacters(in: .whitespacesAndNewlines)),
              port > 0, port <= 65535 else {
            return false
        }
        return true
    }

    private var hasDraftRemote: Bool {
        KumuEndpoint.parseURL(draftRemoteURL, defaultSecure: true) != nil
            && !draftRemoteToken.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    private var canConnect: Bool {
        hasDraftLan || hasDraftRemote
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Picker("连接通道", selection: $selectedTab) {
                        ForEach(ManualConnectTab.allCases) { tab in
                            Text(tab.title).tag(tab)
                        }
                    }
                    .pickerStyle(.segmented)
                    .listRowBackground(Color.clear)
                    .listRowInsets(EdgeInsets(top: 4, leading: 0, bottom: 4, trailing: 0))
                }

                if selectedTab == .remote {
                    remoteSection
                } else {
                    lanSection
                }

                Section {
                    Button {
                        Haptics.lightTap()
                        importFromClipboard()
                    } label: {
                        Label("从剪贴板导入配对链接", systemImage: "doc.on.clipboard")
                    }

                    if let feedback = importFeedback {
                        Text(feedback)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                } footer: {
                    Text("可同时保存外网和局域网两套凭证，连接时会自动按当前网络选路。")
                }

                if let error = appState.connectionError {
                    Section {
                        HStack(alignment: .top, spacing: 8) {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .foregroundStyle(KumuTheme.statusFailed)
                            Text(error)
                                .font(.footnote)
                                .foregroundStyle(.primary)
                        }
                    }
                }
            }
            .navigationTitle("手动配置")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button {
                        Haptics.lightTap()
                        applyDraftAndConnect()
                    } label: {
                        if appState.isConnecting {
                            ProgressView().controlSize(.small)
                        } else {
                            Text("连接").fontWeight(.semibold)
                        }
                    }
                    .disabled(!canConnect || appState.isConnecting)
                }
            }
        }
    }

    private func applyDraftAndConnect() {
        appState.remoteURLText = draftRemoteURL.trimmingCharacters(in: .whitespacesAndNewlines)
        appState.remoteToken = draftRemoteToken.trimmingCharacters(in: .whitespacesAndNewlines)
        appState.host = draftHost.trimmingCharacters(in: .whitespacesAndNewlines)
        appState.portText = draftPortText.trimmingCharacters(in: .whitespacesAndNewlines)
        appState.token = draftLanToken.trimmingCharacters(in: .whitespacesAndNewlines)

        Task {
            await appState.connect()
            if appState.isConnected {
                dismiss()
            }
        }
    }

    private var remoteSection: some View {
        Section {
            LabeledContent("中继地址") {
                TextField("https://relay.example.com/d/...", text: $draftRemoteURL)
                    .multilineTextAlignment(.trailing)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .font(.subheadline.monospaced())
            }

            HStack(spacing: 8) {
                Text("外网 Token")
                    .foregroundStyle(.primary)
                Spacer(minLength: 8)
                Group {
                    if revealRemoteToken {
                        TextField("必填", text: $draftRemoteToken)
                    } else {
                        SecureField("必填", text: $draftRemoteToken)
                    }
                }
                .multilineTextAlignment(.trailing)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .font(.subheadline.monospaced())

                Button {
                    revealRemoteToken.toggle()
                } label: {
                    Image(systemName: revealRemoteToken ? "eye.slash" : "eye")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
            }
        } header: {
            Text("外网中继地址")
        } footer: {
            Text("外网 Token 独立于局域网 Token，可在桌面端「手机连接」中复制配对链接自动填入。")
        }
    }

    private var lanSection: some View {
        Section {
            LabeledContent("主机 IP") {
                TextField("192.168.x.x", text: $draftHost)
                    .multilineTextAlignment(.trailing)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .font(.subheadline.monospaced())
            }

            LabeledContent("端口") {
                TextField("9876", text: $draftPortText)
                    .multilineTextAlignment(.trailing)
                    .keyboardType(.numberPad)
                    .font(.subheadline.monospaced())
            }

            HStack(spacing: 8) {
                Text("局域网 Token")
                    .foregroundStyle(.primary)
                Spacer(minLength: 8)
                Group {
                    if revealLanToken {
                        TextField("必填", text: $draftLanToken)
                    } else {
                        SecureField("必填", text: $draftLanToken)
                    }
                }
                .multilineTextAlignment(.trailing)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .font(.subheadline.monospaced())

                Button {
                    revealLanToken.toggle()
                } label: {
                    Image(systemName: revealLanToken ? "eye.slash" : "eye")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
            }
        } header: {
            Text("局域网直连")
        } footer: {
            Text("与桌面端在同一 Wi-Fi 下时优先走局域网直连，延迟更低。")
        }
    }

    private func importFromClipboard() {
        guard let raw = UIPasteboard.general.string?.trimmingCharacters(in: .whitespacesAndNewlines),
              !raw.isEmpty else {
            importFeedback = "剪贴板为空。"
            Haptics.warning()
            return
        }
        guard let parsed = ConnectLink.parse(raw) else {
            importFeedback = "未识别到有效的 Kumu 配对链接。"
            Haptics.error()
            return
        }

        var imported: [String] = []
        if let lan = parsed.lanEndpoint {
            draftHost = lan.host
            draftPortText = String(lan.port ?? 9876)
            if let tok = parsed.lanToken, !tok.isEmpty {
                draftLanToken = tok
            }
            imported.append("局域网")
        }
        if let remote = parsed.remoteEndpoint {
            draftRemoteURL = remote.httpBaseURL?.absoluteString ?? remote.displayAddress
            if let tok = parsed.remoteToken, !tok.isEmpty {
                draftRemoteToken = tok
            }
            imported.append("外网中继")
            selectedTab = .remote
        } else if parsed.lanEndpoint != nil {
            selectedTab = .lan
        }

        importFeedback = imported.isEmpty
            ? "链接中未包含有效地址。"
            : "已填入：\(imported.joined(separator: " + "))，点右上角「连接」生效。"
        Haptics.success()
    }
}
