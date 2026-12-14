import SwiftUI
import UIKit

struct ConnectView: View {
    @Bindable var appState: AppState
    @Environment(\.colorScheme) private var colorScheme

    @State private var showScanner = false
    @State private var showManualSheet = false
    @State private var manualInitialTab: ManualConnectTab = .remote

    private let contentMaxWidth: CGFloat = 440

    var body: some View {
        NavigationStack {
            ZStack {
                ConnectBackdrop()

                ScrollView {
                    VStack(spacing: 0) {
                        if appState.canQuickReconnect {
                            returningUserContent
                        } else {
                            pairingContent
                        }
                    }
                    .frame(maxWidth: contentMaxWidth)
                    .frame(maxWidth: .infinity)
                    .padding(.horizontal, 24)
                    .padding(.top, 12)
                    .padding(.bottom, 28)
                }
                .scrollDismissesKeyboard(.interactively)
            }
            .toolbar(.hidden, for: .navigationBar)
            .task {
                #if DEBUG
                applyPreviewStateIfNeeded()
                #endif
            }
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

    // MARK: - First-Time Pairing

    private var pairingContent: some View {
        VStack(spacing: 0) {
            mascotHero(size: 104)
                .padding(.top, 16)

            Text("连接你的 Mac")
                .font(.largeTitle.weight(.bold))
                .foregroundStyle(.primary)
                .padding(.top, 20)

            Text("在这台设备上查看会话、回复消息，并随时批准 Mac 上的任务。")
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .lineSpacing(3)
                .padding(.top, 8)
                .padding(.horizontal, 10)

            pairingStepsCard
                .padding(.top, 22)

            if let error = appState.connectionError {
                errorBanner(error)
                    .padding(.top, 14)
            }

            primaryActionButton(
                title: "扫描二维码",
                systemImage: "qrcode.viewfinder",
                isLoading: appState.isConnecting
            ) {
                showScanner = true
            }
            .padding(.top, 22)

            secondaryActionButton(
                title: "粘贴配对链接",
                systemImage: "doc.on.clipboard"
            ) {
                pasteAndConnect()
            }
            .padding(.top, 10)

            manualConfigLink
                .padding(.top, 10)

            Text("手机通过局域网或中继直连，代码与输出不经过第三方服务器。")
                .font(.caption2)
                .foregroundStyle(.tertiary)
                .multilineTextAlignment(.center)
                .lineSpacing(2)
                .padding(.top, 18)
                .padding(.horizontal, 4)
        }
    }

    private var pairingStepsCard: some View {
        VStack(spacing: 0) {
            guideStepRow(
                icon: "macbook",
                tint: KumuTheme.accent,
                title: "在 Mac 上打开「手机连接」",
                detail: "点击左侧栏右下角的手机图标。"
            )
            stepDivider
            guideStepRow(
                icon: "qrcode",
                tint: Color(hex: 0x8B6CF6),
                title: "发起配对",
                detail: "开启远程访问，点按「配对」。"
            )
            stepDivider
            guideStepRow(
                icon: "checkmark.shield.fill",
                tint: KumuTheme.statusRunning,
                title: "扫码并批准",
                detail: "扫码后，在 Mac 上批准此设备。"
            )
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 8)
        .background(
            RoundedRectangle(cornerRadius: 24, style: .continuous)
                .fill(KumuTheme.surface)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 24, style: .continuous)
                .strokeBorder(KumuTheme.border, lineWidth: 1)
        )
        .shadow(color: KumuTheme.cardShadow, radius: 22, y: 10)
    }

    private var stepDivider: some View {
        Rectangle()
            .fill(KumuTheme.border.opacity(0.75))
            .frame(height: 0.8)
            .padding(.leading, 55)
    }

    private func guideStepRow(
        icon: String,
        tint: Color,
        title: String,
        detail: String
    ) -> some View {
        HStack(alignment: .center, spacing: 13) {
            ZStack {
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .fill(tint.opacity(0.14))
                    .frame(width: 42, height: 42)
                Image(systemName: icon)
                    .font(.system(size: 18, weight: .semibold))
                    .foregroundStyle(tint)
            }

            VStack(alignment: .leading, spacing: 3) {
                Text(title)
                    .font(.callout.weight(.semibold))
                    .foregroundStyle(.primary)
                    .fixedSize(horizontal: false, vertical: true)
                Text(detail)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .lineSpacing(1.5)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Spacer(minLength: 0)
        }
        .padding(.vertical, 11)
    }

    // MARK: - Returning User

    private var returningUserContent: some View {
        VStack(spacing: 0) {
            mascotHero(size: 82)
                .padding(.top, 18)

            HStack(spacing: 6) {
                Circle()
                    .fill(KumuTheme.accent)
                    .frame(width: 6, height: 6)
                Text("已配对")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 4)
            .background(KumuTheme.surface, in: Capsule())
            .overlay(Capsule().strokeBorder(KumuTheme.border, lineWidth: 1))
            .padding(.top, 16)

            Text(hostTitle)
                .font(.title2.weight(.bold))
                .foregroundStyle(.primary)
                .lineLimit(1)
                .padding(.top, 12)

            Text(routeSummaryText)
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .padding(.top, 5)

            savedHostCard
                .padding(.top, 22)

            if let error = appState.connectionError {
                errorBanner(error)
                    .padding(.top, 14)
            }

            returningActions
                .padding(.top, 16)
        }
    }

    private var hostTitle: String {
        appState.lastHostName.isEmpty ? "你的 Mac" : appState.lastHostName
    }

    private var savedHostCard: some View {
        VStack(spacing: 14) {
            HStack(spacing: 8) {
                Text("连接通道")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)

                Spacer(minLength: 8)

                Button {
                    Haptics.lightTap()
                    openManualSheet()
                } label: {
                    HStack(spacing: 4) {
                        Image(systemName: "slider.horizontal.3")
                        Text("编辑")
                    }
                    .font(.caption.weight(.medium))
                    .foregroundStyle(KumuTheme.accent)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(KumuTheme.accent.opacity(0.1), in: Capsule())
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

            primaryActionButton(
                title: connectButtonTitle,
                systemImage: "bolt.fill",
                isLoading: appState.isConnecting
            ) {
                Task { await appState.connect() }
            }
        }
        .padding(16)
        .background(
            RoundedRectangle(cornerRadius: 24, style: .continuous)
                .fill(KumuTheme.surface)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 24, style: .continuous)
                .strokeBorder(KumuTheme.border, lineWidth: 1)
        )
        .shadow(color: KumuTheme.cardShadow, radius: 22, y: 10)
    }

    private func endpointRow(
        icon: String,
        title: String,
        address: String,
        isPreferred: Bool
    ) -> some View {
        HStack(spacing: 12) {
            ZStack {
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(KumuTheme.secondarySurface)
                    .frame(width: 34, height: 34)
                Image(systemName: icon)
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(isPreferred ? KumuTheme.accent : .secondary)
            }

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

    private var returningActions: some View {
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

    private func compactActionButton(
        icon: String,
        title: String,
        action: @escaping () -> Void
    ) -> some View {
        Button {
            Haptics.lightTap()
            action()
        } label: {
            VStack(spacing: 7) {
                Image(systemName: icon)
                    .font(.callout.weight(.medium))
                    .foregroundStyle(KumuTheme.accent)
                Text(title)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.primary)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 13)
            .background(
                RoundedRectangle(cornerRadius: 16, style: .continuous)
                    .fill(KumuTheme.surface)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 16, style: .continuous)
                    .strokeBorder(KumuTheme.border, lineWidth: 1)
            )
        }
        .buttonStyle(PressableButtonStyle())
        .disabled(appState.isConnecting)
    }

    // MARK: - Shared Pieces

    private func mascotHero(size: CGFloat) -> some View {
        Image("Mascot")
            .resizable()
            .interpolation(.high)
            .scaledToFill()
            .frame(width: size, height: size)
            .clipShape(RoundedRectangle(cornerRadius: size * 0.24, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: size * 0.24, style: .continuous)
                    .strokeBorder(Color.white.opacity(0.35), lineWidth: 1)
            )
            .shadow(
                color: .black.opacity(colorScheme == .dark ? 0.45 : 0.16),
                radius: size * 0.15,
                y: size * 0.085
            )
            .background {
                Circle()
                    .fill(
                        RadialGradient(
                            colors: [KumuTheme.accent.opacity(0.17), .clear],
                            center: .center,
                            startRadius: 0,
                            endRadius: size * 1.05
                        )
                    )
                    .frame(width: size * 2.4, height: size * 2.4)
            }
            .accessibilityHidden(true)
    }

    private func primaryActionButton(
        title: String,
        systemImage: String,
        isLoading: Bool,
        action: @escaping () -> Void
    ) -> some View {
        Button {
            Haptics.lightTap()
            action()
        } label: {
            HStack(spacing: 9) {
                if isLoading {
                    ProgressView()
                        .tint(KumuTheme.ctaForeground(for: colorScheme))
                    Text("正在连接…")
                        .font(.body.weight(.semibold))
                } else {
                    Image(systemName: systemImage)
                        .font(.system(size: 18, weight: .semibold))
                    Text(title)
                        .font(.body.weight(.semibold))
                }
            }
            .foregroundStyle(KumuTheme.ctaForeground(for: colorScheme))
            .frame(maxWidth: .infinity)
            .frame(minHeight: 56)
            .background(Capsule().fill(KumuTheme.ctaGradient))
            .overlay(
                Capsule()
                    .strokeBorder(Color.white.opacity(0.16), lineWidth: 1)
            )
            .shadow(
                color: KumuTheme.accent.opacity(colorScheme == .dark ? 0.34 : 0.24),
                radius: 18,
                y: 9
            )
            .opacity(isLoading ? 0.85 : 1)
        }
        .buttonStyle(PressableButtonStyle())
        .disabled(isLoading)
    }

    private func secondaryActionButton(
        title: String,
        systemImage: String,
        action: @escaping () -> Void
    ) -> some View {
        Button {
            Haptics.lightTap()
            action()
        } label: {
            HStack(spacing: 8) {
                Image(systemName: systemImage)
                    .font(.body.weight(.medium))
                Text(title)
                    .font(.body.weight(.medium))
            }
            .foregroundStyle(.primary)
            .frame(maxWidth: .infinity)
            .frame(minHeight: 54)
            .background(Capsule().fill(KumuTheme.surface))
            .overlay(
                Capsule()
                    .strokeBorder(KumuTheme.border, lineWidth: 1)
            )
        }
        .buttonStyle(PressableButtonStyle())
        .disabled(appState.isConnecting)
    }

    private var manualConfigLink: some View {
        Button {
            Haptics.lightTap()
            openManualSheet()
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "slider.horizontal.3")
                    .font(.caption.weight(.semibold))
                Text("手动配置连接")
                    .font(.subheadline.weight(.medium))
            }
            .foregroundStyle(KumuTheme.accent)
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(appState.isConnecting)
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
        .padding(14)
        .background(
            KumuTheme.statusFailed.opacity(0.1),
            in: RoundedRectangle(cornerRadius: 16, style: .continuous)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .strokeBorder(KumuTheme.statusFailed.opacity(0.22), lineWidth: 1)
        )
    }

    // MARK: - Actions

    #if DEBUG
    /// Local UI verification hook: `SIMCTL_CHILD_KUMU_UI_PREVIEW=returning`
    /// renders the saved-host state without a live desktop, and `=manual`
    /// opens the manual sheet on launch. Never active in release builds.
    private func applyPreviewStateIfNeeded() {
        let raw = ProcessInfo.processInfo.environment["KUMU_UI_PREVIEW"] ?? ""
        switch raw {
        case "manual":
            showManualSheet = true
        case "returning":
            appState.applyConnectUIPreviewIfNeeded()
        default:
            break
        }
    }
    #endif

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

// MARK: - Backdrop

/// Warm paper with a faint dot grid, giving the empty pairing screen the same
/// quiet texture as the desktop app instead of a flat gray field.
private struct ConnectBackdrop: View {
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        ZStack(alignment: .top) {
            KumuTheme.background

            Canvas { context, size in
                let spacing: CGFloat = 22
                let radius: CGFloat = 1.1
                let dot = colorScheme == .dark
                    ? Color.white.opacity(0.055)
                    : Color(hex: 0x1C1C1E).opacity(0.07)

                var y = spacing / 2
                while y < size.height + spacing {
                    var x = spacing / 2
                    while x < size.width + spacing {
                        let rect = CGRect(
                            x: x - radius,
                            y: y - radius,
                            width: radius * 2,
                            height: radius * 2
                        )
                        context.fill(Path(ellipseIn: rect), with: .color(dot))
                        x += spacing
                    }
                    y += spacing
                }
            }

            RadialGradient(
                colors: [KumuTheme.accent.opacity(0.07), .clear],
                center: .top,
                startRadius: 0,
                endRadius: 380
            )
            .frame(height: 520)
            .allowsHitTesting(false)
        }
        .ignoresSafeArea()
        .accessibilityHidden(true)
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
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.colorScheme) private var colorScheme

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
            ScrollView {
                VStack(spacing: 18) {
                    channelPicker

                    if selectedTab == .remote {
                        remoteCard
                    } else {
                        lanCard
                    }

                    importCard

                    if let error = appState.connectionError {
                        errorCard(error)
                    }
                }
                .padding(.horizontal, 20)
                .padding(.top, 14)
                .padding(.bottom, 140)
            }
            .scrollDismissesKeyboard(.interactively)
            .background(KumuTheme.background.ignoresSafeArea())
            .navigationTitle("手动配置")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消") { dismiss() }
                }
            }
            .safeAreaInset(edge: .bottom) {
                connectBar
            }
        }
    }

    // MARK: Channel Picker

    private var channelPicker: some View {
        HStack(spacing: 6) {
            ForEach(ManualConnectTab.allCases) { tab in
                let isSelected = selectedTab == tab
                Button {
                    Haptics.selection()
                    if reduceMotion {
                        selectedTab = tab
                    } else {
                        withAnimation(.easeOut(duration: 0.16)) {
                            selectedTab = tab
                        }
                    }
                } label: {
                    Text(tab.title)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(
                            isSelected
                                ? KumuTheme.ctaForeground(for: colorScheme)
                                : Color.secondary
                        )
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 9)
                        .background {
                            if isSelected {
                                Capsule().fill(KumuTheme.accent)
                            }
                        }
                        .contentShape(Capsule())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(4)
        .background(KumuTheme.secondarySurface, in: Capsule())
    }

    // MARK: Remote

    private var remoteCard: some View {
        VStack(alignment: .leading, spacing: 16) {
            cardHeader(icon: "icloud", title: "外网中继")

            fieldGroup(title: "中继地址") {
                TextField("https://relay.example.com/d/…", text: $draftRemoteURL)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .font(.subheadline.monospaced())
                    .padding(.horizontal, 14)
                    .padding(.vertical, 12)
                    .background(
                        KumuTheme.secondarySurface,
                        in: RoundedRectangle(cornerRadius: 12, style: .continuous)
                    )
            }

            fieldGroup(title: "外网 Token") {
                secureField(text: $draftRemoteToken, reveal: $revealRemoteToken, placeholder: "必填")
            }

            Text("外网 Token 独立于局域网 Token，可在桌面端「手机连接」中复制配对链接自动填入。")
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(18)
        .background(
            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .fill(KumuTheme.surface)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .strokeBorder(KumuTheme.border, lineWidth: 1)
        )
    }

    // MARK: LAN

    private var lanCard: some View {
        VStack(alignment: .leading, spacing: 16) {
            cardHeader(icon: "wifi", title: "局域网直连")

            fieldGroup(title: "主机 IP") {
                TextField("192.168.x.x", text: $draftHost)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .font(.subheadline.monospaced())
                    .padding(.horizontal, 14)
                    .padding(.vertical, 12)
                    .background(
                        KumuTheme.secondarySurface,
                        in: RoundedRectangle(cornerRadius: 12, style: .continuous)
                    )
            }

            fieldGroup(title: "端口") {
                TextField("9876", text: $draftPortText)
                    .keyboardType(.numberPad)
                    .font(.subheadline.monospaced())
                    .padding(.horizontal, 14)
                    .padding(.vertical, 12)
                    .background(
                        KumuTheme.secondarySurface,
                        in: RoundedRectangle(cornerRadius: 12, style: .continuous)
                    )
            }

            fieldGroup(title: "局域网 Token") {
                secureField(text: $draftLanToken, reveal: $revealLanToken, placeholder: "必填")
            }

            Text("与桌面端在同一 Wi-Fi 下时优先走局域网直连，延迟更低。")
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(18)
        .background(
            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .fill(KumuTheme.surface)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .strokeBorder(KumuTheme.border, lineWidth: 1)
        )
    }

    private func cardHeader(icon: String, title: String) -> some View {
        HStack(spacing: 8) {
            Image(systemName: icon)
                .font(.footnote.weight(.semibold))
                .foregroundStyle(KumuTheme.accent)
            Text(title)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(.primary)
            Spacer()
        }
    }

    private func fieldGroup<Content: View>(
        title: String,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            Text(title)
                .font(.caption.weight(.medium))
                .foregroundStyle(.secondary)
            content()
        }
    }

    private func secureField(
        text: Binding<String>,
        reveal: Binding<Bool>,
        placeholder: String
    ) -> some View {
        HStack(spacing: 8) {
            Group {
                if reveal.wrappedValue {
                    TextField(placeholder, text: text)
                } else {
                    SecureField(placeholder, text: text)
                }
            }
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .font(.subheadline.monospaced())

            Button {
                Haptics.lightTap()
                reveal.wrappedValue.toggle()
            } label: {
                Image(systemName: reveal.wrappedValue ? "eye.slash" : "eye")
                    .font(.footnote.weight(.medium))
                    .foregroundStyle(.secondary)
                    .frame(width: 28, height: 28)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(reveal.wrappedValue ? "隐藏 Token" : "显示 Token")
        }
        .padding(.leading, 14)
        .padding(.trailing, 6)
        .padding(.vertical, 8)
        .background(
            KumuTheme.secondarySurface,
            in: RoundedRectangle(cornerRadius: 12, style: .continuous)
        )
    }

    // MARK: Clipboard Import

    private var importCard: some View {
        VStack(alignment: .leading, spacing: 10) {
            Button {
                Haptics.lightTap()
                importFromClipboard()
            } label: {
                HStack(spacing: 12) {
                    ZStack {
                        RoundedRectangle(cornerRadius: 11, style: .continuous)
                            .fill(KumuTheme.accent.opacity(0.12))
                            .frame(width: 38, height: 38)
                        Image(systemName: "doc.on.clipboard")
                            .font(.footnote.weight(.semibold))
                            .foregroundStyle(KumuTheme.accent)
                    }

                    VStack(alignment: .leading, spacing: 2) {
                        Text("从剪贴板导入配对链接")
                            .font(.subheadline.weight(.medium))
                            .foregroundStyle(.primary)
                        Text("自动填入局域网与外网凭证")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }

                    Spacer(minLength: 8)

                    Image(systemName: "arrow.down.circle")
                        .font(.footnote)
                        .foregroundStyle(.tertiary)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if let feedback = importFeedback {
                Text(feedback)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(16)
        .background(
            RoundedRectangle(cornerRadius: 20, style: .continuous)
                .fill(KumuTheme.surface)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 20, style: .continuous)
                .strokeBorder(KumuTheme.border, lineWidth: 1)
        )
    }

    private func errorCard(_ message: String) -> some View {
        HStack(alignment: .top, spacing: 9) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(KumuTheme.statusFailed)
                .font(.footnote)
                .padding(.top, 1)
            Text(message)
                .font(.footnote)
                .foregroundStyle(.primary)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
        }
        .padding(14)
        .background(
            KumuTheme.statusFailed.opacity(0.1),
            in: RoundedRectangle(cornerRadius: 16, style: .continuous)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .strokeBorder(KumuTheme.statusFailed.opacity(0.22), lineWidth: 1)
        )
    }

    // MARK: Bottom Bar

    private var connectBar: some View {
        VStack(spacing: 0) {
            Button {
                Haptics.lightTap()
                applyDraftAndConnect()
            } label: {
                HStack(spacing: 8) {
                    if appState.isConnecting {
                        ProgressView()
                            .tint(canConnect ? KumuTheme.ctaForeground(for: colorScheme) : .secondary)
                        Text("正在连接…")
                            .font(.body.weight(.semibold))
                    } else {
                        Text("连接")
                            .font(.body.weight(.semibold))
                    }
                }
                .foregroundStyle(
                    canConnect ? KumuTheme.ctaForeground(for: colorScheme) : Color.secondary
                )
                .frame(maxWidth: .infinity)
                .frame(minHeight: 54)
                .background {
                    if canConnect {
                        Capsule().fill(KumuTheme.ctaGradient)
                    } else {
                        Capsule().fill(KumuTheme.secondarySurface)
                    }
                }
                .shadow(
                    color: canConnect ? KumuTheme.accent.opacity(0.22) : .clear,
                    radius: 16,
                    y: 8
                )
            }
            .buttonStyle(PressableButtonStyle())
            .disabled(!canConnect || appState.isConnecting)

            if !canConnect {
                Text("请至少填写一套完整的通道凭证")
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
                    .padding(.top, 8)
            }
        }
        .padding(.horizontal, 20)
        .padding(.top, 12)
        .padding(.bottom, 8)
        .background(.ultraThinMaterial)
        .overlay(alignment: .top) {
            Rectangle()
                .fill(KumuTheme.border.opacity(0.8))
                .frame(height: 0.8)
        }
    }

    // MARK: Actions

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
            : "已填入：\(imported.joined(separator: " + "))，点下方「连接」生效。"
        Haptics.success()
    }
}
