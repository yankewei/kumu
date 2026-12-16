import SwiftUI
import UIKit

private enum PaneMode: String {
    case terminal
    case artifacts
    case git

    var id: String { rawValue }
}

struct TerminalPaneView: View {
    @Bindable var appState: AppState
    let initialPane: PaneSummary

    @Environment(\.colorScheme) private var colorScheme
    @FocusState private var isComposeFocused: Bool

    @State private var activePaneId: UInt64
    @State private var paneMode: PaneMode = .terminal
    @State private var controller = TerminalController()
    @State private var keyboardState = TerminalKeyboardState()
    @State private var isAttaching = true
    @State private var showAttachingSpinner = false
    @State private var isAttached = false
    @State private var committedPaneId: UInt64?
    @State private var isViewVisible = false
    @State private var attachAttempt: UInt64 = 0
    @State private var attachRpcCompleted = false
    @State private var attachSnapshotCommitted = false
    @State private var attachSpinnerTask: Task<Void, Never>?
    @State private var snapshotRevealFallbackTask: Task<Void, Never>?
    @State private var errorMessage: String?
    @State private var sizeLabel = ""
    @State private var lastSentSize: (cols: Int, rows: Int)?
    @State private var resizeTask: Task<Void, Never>?
    @State private var composeText = ""
    @State private var pinchBaseFontSize: Double?
    @State private var showFontSizeToast = false
    @State private var fontToastTask: Task<Void, Never>?

    // In-terminal Artifacts & Git state
    @State private var artifactList: ArtifactListResult?
    @State private var isLoadingArtifacts = false
    @State private var artifactError: String?
    @State private var selectedArtifact: ArtifactMeta?

    @State private var gitChanges: GitChangesResult?
    @State private var gitCommits: [GitCommit] = []
    @State private var gitBranch = ""
    @State private var gitIsRepo = true
    @State private var hasMoreCommits = false
    @State private var isLoadingGitChanges = false
    @State private var isLoadingGitCommits = false
    @State private var gitError: String?
    @State private var selectedDiff: DiffTarget?

    init(appState: AppState, initialPane: PaneSummary) {
        self.appState = appState
        self.initialPane = initialPane
        _activePaneId = State(initialValue: initialPane.id)
    }

    private static let terminalHorizontalPadding: CGFloat = 10
    private static let terminalVerticalPadding: CGFloat = 4

    private var livePane: PaneSummary {
        appState.panes.first(where: { $0.id == activePaneId }) ?? initialPane
    }

    private var terminalBgColor: Color {
        Color(uiColor: KumuTheme.terminalBackground(for: colorScheme == .dark ? .dark : .light))
    }

    private var otherPanes: [PaneSummary] {
        appState.sortedPanes.filter { $0.id != activePaneId }
    }

    private var attachTaskKey: String {
        "\(activePaneId)-\(appState.reconnectGeneration)"
    }

    var body: some View {
        VStack(spacing: 0) {
            paneModeBar

            // Keep the full terminal + bottom composer mounted at a constant size
            // underneath overlays so switching to Artifacts/Git never triggers a
            // spurious `pane.resize` or TUI redraw. Connection banners overlay the
            // canvas for the same reason: connecting must not reflow the PTY.
            ZStack(alignment: .top) {
                VStack(spacing: 0) {
                    ZStack {
                        ZStack {
                            terminalBgColor
                                .ignoresSafeArea(.container, edges: .horizontal)
                                .contentShape(Rectangle())
                                .onTapGesture {
                                    guard !livePane.exited else { return }
                                    controller.handlePaddingTap()
                                }

                            SwiftTermView(
                                controller: controller,
                                fontSize: CGFloat(appState.terminalFontSize),
                                colorScheme: colorScheme,
                                isInteractive: paneMode == .terminal && !livePane.exited && appState.isConnected,
                                keyboardState: keyboardState,
                                onResize: { cols, rows in
                                    scheduleResize(cols: cols, rows: rows)
                                },
                                onSendBytes: { data in
                                    sendRawBytes(data)
                                },
                                onTerminalFocusChanged: { isFocused in
                                    keyboardState.setTerminalFocused(isFocused)
                                },
                                onDismissCompose: {
                                    dismissAllKeyboards()
                                }
                            )
                            .padding(.horizontal, Self.terminalHorizontalPadding)
                            .padding(.vertical, Self.terminalVerticalPadding)
                        }
                        .gesture(pinchToZoomGesture)

                        if isAttaching {
                            // Opaque cover matching the terminal canvas hides
                            // reset, initial scrollback ingestion, and first
                            // Metal frame setup until the snapshot is committed.
                            terminalBgColor
                                .ignoresSafeArea(.container, edges: .horizontal)
                                .overlay {
                                    if showAttachingSpinner {
                                        VStack(spacing: 8) {
                                            ProgressView()
                                            Text("正在同步终端…")
                                                .font(.caption.weight(.medium))
                                                .foregroundStyle(.secondary)
                                        }
                                        .padding(.horizontal, 18)
                                        .padding(.vertical, 14)
                                        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                                        .transition(.opacity)
                                    }
                                }
                                .transition(.opacity)
                        }

                        if showFontSizeToast {
                            Text("\(Int(appState.terminalFontSize)) pt")
                                .font(.subheadline.monospacedDigit().weight(.semibold))
                                .padding(.horizontal, 14)
                                .padding(.vertical, 7)
                                .background(.ultraThinMaterial, in: Capsule())
                                .transition(.opacity.combined(with: .scale(scale: 0.92)))
                        }
                    }
                    .animation(.easeOut(duration: 0.12), value: isAttaching)
                    .animation(.easeOut(duration: 0.12), value: showAttachingSpinner)

                    if !livePane.exited {
                        VStack(spacing: 0) {
                            if livePane.isWaiting {
                                Divider()
                                waitingActionBar
                                    .transition(.move(edge: .bottom).combined(with: .opacity))
                            }
                            Divider()
                            composerPanel
                        }
                        .background(.bar)
                        .animation(.easeInOut(duration: 0.18), value: livePane.isWaiting)
                    } else {
                        HStack(spacing: 8) {
                            Image(systemName: "stop.circle")
                            Text("终端会话已退出")
                            Spacer()
                        }
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 14)
                        .padding(.vertical, 10)
                        .background(.bar)
                    }
                }
                .allowsHitTesting(paneMode == .terminal)

                if paneMode == .artifacts {
                    PaneArtifactsView(
                        result: artifactList,
                        isLoading: isLoadingArtifacts,
                        errorMessage: artifactError,
                        onRefresh: { await loadArtifacts() },
                        onSelect: { selectedArtifact = $0 }
                    )
                    .transition(.opacity)
                }

                if paneMode == .git {
                    PaneGitView(
                        changes: gitChanges,
                        commits: gitCommits,
                        branch: gitBranch,
                        isRepo: gitIsRepo,
                        hasMoreCommits: hasMoreCommits,
                        isLoadingChanges: isLoadingGitChanges,
                        isLoadingCommits: isLoadingGitCommits,
                        errorMessage: gitError,
                        onRefreshChanges: { await loadGitChanges() },
                        onLoadCommits: { reset in await loadGitCommits(reset: reset) },
                        onSelectChange: { change in
                            selectedDiff = .change(projectId: livePane.project, change: change)
                        },
                        onSelectCommit: { commit in
                            selectedDiff = .commit(projectId: livePane.project, commit: commit)
                        }
                    )
                    .transition(.opacity)
                }

                if appState.shouldShowDisconnectedBanner {
                    disconnectedBanner
                        .transition(.move(edge: .top).combined(with: .opacity))
                } else if let errorMessage {
                    errorBanner(errorMessage)
                        .transition(.move(edge: .top).combined(with: .opacity))
                }
            }
        }
        .navigationTitle(livePane.displayTitle)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                paneTitleMenu
            }
            ToolbarItem(placement: .topBarTrailing) {
                moreActionsMenu
            }
        }
        .fullScreenCover(item: $selectedArtifact) { artifact in
            ArtifactReaderView(
                appState: appState,
                artifact: artifact,
                onDismiss: { selectedArtifact = nil }
            )
        }
        .fullScreenCover(item: $selectedDiff) { target in
            DiffViewerView(
                appState: appState,
                pane: livePane,
                target: target,
                onDismiss: { selectedDiff = nil },
                onCommentSent: {
                    selectedDiff = nil
                    paneMode = .terminal
                }
            )
        }
        .onChange(of: isComposeFocused) { _, focused in
            keyboardState.setComposeFocused(focused)
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillShowNotification)) { notification in
            guard paneMode == .terminal, selectedArtifact == nil, selectedDiff == nil else { return }
            let endFrame = (notification.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect) ?? .zero
            let affectsLayout = controller.keyboardFrameAffectsLayout(endFrame)
            keyboardState.applyKeyboardWillShow(frameHeight: endFrame.height, affectsLayout: affectsLayout)
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)) { _ in
            keyboardState.applyKeyboardWillHide()
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardDidHideNotification)) { _ in
            keyboardState.applyKeyboardDidHide()
        }
        .onChange(of: paneMode) { _, mode in
            if mode != .terminal {
                dismissAllKeyboards()
            }
            if mode == .artifacts {
                Task { await loadArtifacts() }
            } else if mode == .git {
                Task { await loadGitChanges() }
            }
        }
        .task(id: attachTaskKey) {
            await attach(paneId: activePaneId)
            // Artifact badges are nice-to-have: load them after the terminal has
            // painted so they never compete with the attach round trip.
            try? await Task.sleep(for: .milliseconds(900))
            guard !Task.isCancelled, paneMode == .terminal else { return }
            await loadArtifacts()
        }
        .onAppear {
            isViewVisible = true
            appState.setTerminalActive(true)
        }
        .onDisappear {
            isViewVisible = false
            appState.setTerminalActive(false)
            detach(paneId: activePaneId)
        }
    }

    private var paneModeBar: some View {
        HStack(spacing: 0) {
            modeSegment(.terminal, title: "终端", badge: nil, badgeColor: KumuTheme.accent)
            modeSegment(
                .artifacts,
                title: "产物",
                badge: artifactList.flatMap { $0.totalCount > 0 ? $0.totalCount : nil },
                badgeColor: KumuTheme.accent
            )
            modeSegment(
                .git,
                title: "Git",
                badge: gitChanges.flatMap { $0.totalCount > 0 ? $0.totalCount : nil },
                badgeColor: KumuTheme.statusPermission
            )
        }
        .padding(3)
        .background(KumuTheme.secondarySurface, in: Capsule())
        .overlay(
            Capsule()
                .strokeBorder(KumuTheme.border, lineWidth: 1)
        )
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(.bar)
        .overlay(alignment: .bottom) {
            Divider()
        }
    }

    private func modeSegment(_ mode: PaneMode, title: String, badge: Int?, badgeColor: Color) -> some View {
        let isSelected = paneMode == mode
        return Button {
            guard paneMode != mode else { return }
            Haptics.selection()
            withAnimation(.easeInOut(duration: 0.14)) {
                paneMode = mode
            }
        } label: {
            HStack(spacing: 5) {
                Text(title)
                    .font(.caption.weight(.semibold))
                if let badge {
                    Text("\(badge)")
                        .font(.caption2.monospacedDigit().weight(.bold))
                        .foregroundStyle(badgeColor)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(badgeColor.opacity(0.15), in: Capsule())
                }
            }
            .foregroundStyle(isSelected ? .primary : .secondary)
            .frame(maxWidth: .infinity)
            .frame(height: 28)
            .background(
                isSelected ? KumuTheme.surface : Color.clear,
                in: Capsule()
            )
            .shadow(color: isSelected ? Color.black.opacity(0.08) : .clear, radius: 3, y: 1)
        }
        .buttonStyle(.plain)
    }

    // MARK: - Title & Toolbar

    private var paneTitleMenu: some View {
        Menu {
            Section("当前终端") {
                Label("\(livePane.displayTitle)（\(livePane.statusLabel)）", systemImage: "checkmark")
            }

            if !otherPanes.isEmpty {
                Section("切换终端") {
                    ForEach(otherPanes) { pane in
                        Button {
                            switchToPane(pane.id)
                        } label: {
                            HStack {
                                Text("\(pane.displayTitle) · \(pane.projectName)")
                                if pane.isAgent {
                                    Text(pane.statusLabel)
                                }
                            }
                        }
                    }
                }
            }
        } label: {
            VStack(spacing: 1) {
                HStack(spacing: 5) {
                    if livePane.isAgent {
                        StatusDot(pane: livePane, size: 6)
                    }
                    Text(livePane.displayTitle)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    if !otherPanes.isEmpty {
                        Image(systemName: "chevron.down")
                            .font(.system(size: 9, weight: .semibold))
                            .foregroundStyle(.tertiary)
                    }
                }
                Text(headerSubtitle)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
        }
    }

    private var headerSubtitle: String {
        var parts = [livePane.projectName]
        if livePane.isAgent {
            parts.append(livePane.statusLabel)
        } else if let tab = livePane.tabName, !tab.isEmpty {
            parts.append(tab)
        }
        return parts.joined(separator: " · ")
    }

    private var moreActionsMenu: some View {
        Menu {
            if !sizeLabel.isEmpty {
                Section("终端尺寸 \(sizeLabel) · \(Int(appState.terminalFontSize)) pt") {
                    Button {
                        adjustFontSize(by: 1)
                    } label: {
                        Label("放大字号", systemImage: "textformat.size.larger")
                    }
                    .disabled(appState.terminalFontSize >= 20)

                    Button {
                        adjustFontSize(by: -1)
                    } label: {
                        Label("缩小字号", systemImage: "textformat.size.smaller")
                    }
                    .disabled(appState.terminalFontSize <= 9)

                    if Int(appState.terminalFontSize) != 12 {
                        Button {
                            setFontSize(12)
                        } label: {
                            Label("恢复默认字号 (12 pt)", systemImage: "arrow.counterclockwise")
                        }
                    }
                }
            } else {
                Button {
                    adjustFontSize(by: 1)
                } label: {
                    Label("放大字号", systemImage: "textformat.size.larger")
                }
                Button {
                    adjustFontSize(by: -1)
                } label: {
                    Label("缩小字号", systemImage: "textformat.size.smaller")
                }
            }

            Divider()

            Button {
                Haptics.lightTap()
                Task { await attach(paneId: activePaneId, waitForLayoutSettle: false, allowIdenticalSkip: false) }
            } label: {
                Label("重新同步画面", systemImage: "arrow.clockwise")
            }

            Button {
                Haptics.lightTap()
                controller.clearScreen()
            } label: {
                Label("清空本地缓冲", systemImage: "eraser")
            }
        } label: {
            Image(systemName: "ellipsis.circle")
        }
        .accessibilityLabel("终端选项")
    }

    // MARK: - Banners

    private var disconnectedBanner: some View {
        Button {
            Haptics.lightTap()
            Task { await appState.reconnectNow() }
        } label: {
            HStack(spacing: 8) {
                if appState.isReconnecting {
                    ProgressView().controlSize(.mini)
                    Text("正在重新连接桌面端…")
                } else {
                    Image(systemName: "wifi.slash")
                    Text("连接已断开，轻点重连")
                }
                Spacer()
            }
            .font(.caption.weight(.medium))
            .foregroundStyle(KumuTheme.statusPermission)
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
            .background(KumuTheme.statusPermission.opacity(0.14))
        }
        .buttonStyle(.plain)
        .disabled(appState.isReconnecting)
    }

    private func errorBanner(_ message: String) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill")
            Text(message)
                .lineLimit(2)
            Spacer()
            Button {
                errorMessage = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.caption2.weight(.bold))
            }
            .buttonStyle(.plain)
        }
        .font(.caption)
        .foregroundStyle(KumuTheme.statusPermission)
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .background(KumuTheme.statusPermission.opacity(0.14))
    }

    // MARK: - Contextual Waiting Quick Reply Bar

    private var waitingActionBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                HStack(spacing: 5) {
                    StatusDot(pane: livePane, size: 6)
                    Text(livePane.statusLabel)
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(KumuTheme.statusColor(for: livePane))
                }
                .padding(.trailing, 2)

                if livePane.attention == "permission" {
                    quickReplyChip("允许 (y)", tint: KumuTheme.statusRunning, prominent: true) {
                        sendQuickText("y")
                    }
                    quickReplyChip("拒绝 (n)", tint: KumuTheme.statusFailed) {
                        sendQuickText("n")
                    }
                    quickReplyChip("1") { sendQuickText("1") }
                    quickReplyChip("2") { sendQuickText("2") }
                    quickReplyChip("Esc") { sendKey("escape") }
                } else {
                    quickReplyChip("1") { sendQuickText("1") }
                    quickReplyChip("2") { sendQuickText("2") }
                    quickReplyChip("3") { sendQuickText("3") }
                    quickReplyChip("继续 (回车)", tint: KumuTheme.accent, prominent: true) {
                        sendKey("enter")
                    }
                    quickReplyChip("Esc") { sendKey("escape") }
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
        }
        .background(KumuTheme.statusColor(for: livePane).opacity(0.08))
    }

    private func quickReplyChip(
        _ title: String,
        tint: Color = .primary,
        prominent: Bool = false,
        action: @escaping () -> Void
    ) -> some View {
        Button {
            Haptics.mediumTap()
            action()
        } label: {
            Text(title)
                .font(.caption.weight(.semibold))
                // Prominent chips sit on a light tint in dark mode (status
                // green / accent), so dark text keeps them legible there.
                .foregroundStyle(
                    prominent
                        ? KumuTheme.ctaForeground(for: colorScheme)
                        : tint
                )
                .padding(.horizontal, 12)
                .frame(minHeight: 30)
                .background(
                    Capsule().fill(prominent ? tint : tint.opacity(0.14))
                )
                .overlay(
                    Capsule()
                        .strokeBorder(prominent ? Color.clear : tint.opacity(0.22), lineWidth: 1)
                )
        }
        .buttonStyle(.plain)
    }

    // MARK: - Developer Key Bar & Compose Bar

    private static let singleRowBarHeight: CGFloat = 48

    /// Compact bottom panel:
    /// - Idle: developer key strip stacked above the compose bar.
    /// - Compose focused: single-row compose bar (left dismiss, text field, right send).
    /// - Direct terminal focused: single-row developer key bar with pinned
    ///   compose-switch and keyboard-dismiss buttons at the same height, so
    ///   switching between compose and direct input avoids extra PTY resizes.
    private var composerPanel: some View {
        let isDirect = keyboardState.panelMode == .terminalDirect
        return VStack(spacing: 0) {
            if keyboardState.panelMode == .idle {
                developerKeyBar
                    .transition(.opacity)
                Divider()
            }

            ZStack {
                // Keep `composeBar` mounted underneath direct mode so tapping
                // "switch to compose" transfers first responder immediately
                // without bouncing the keyboard or losing draft text.
                composeBar
                    .frame(maxHeight: isDirect ? Self.singleRowBarHeight : nil)
                    .clipped()
                    .opacity(isDirect ? 0 : 1)
                    .allowsHitTesting(!isDirect)
                    .accessibilityHidden(isDirect)

                if isDirect {
                    directTerminalBar
                        .transition(.opacity)
                }
            }
        }
        .animation(.easeOut(duration: 0.12), value: keyboardState.panelMode)
    }

    private var developerKeyBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            developerKeyRow
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
        }
    }

    private var directTerminalBar: some View {
        HStack(spacing: 0) {
            ScrollView(.horizontal, showsIndicators: false) {
                developerKeyRow
                    .padding(.leading, 10)
                    .padding(.trailing, 8)
                    .padding(.vertical, 7)
            }

            Divider()
                .frame(height: 22)

            HStack(spacing: 6) {
                Button {
                    Haptics.lightTap()
                    focusComposeFromDirectMode()
                } label: {
                    ZStack(alignment: .topTrailing) {
                        Image(systemName: "text.bubble")
                            .font(.callout.weight(.medium))
                            .foregroundStyle(composeText.isEmpty ? Color.primary : KumuTheme.accent)
                            .frame(width: 34, height: 34)
                            .background(
                                (composeText.isEmpty ? KumuTheme.secondarySurface : KumuTheme.accent.opacity(0.14)),
                                in: RoundedRectangle(cornerRadius: 10, style: .continuous)
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: 10, style: .continuous)
                                    .strokeBorder(KumuTheme.border, lineWidth: 1)
                            )
                        if !composeText.isEmpty {
                            Circle()
                                .fill(KumuTheme.accent)
                                .frame(width: 7, height: 7)
                                .offset(x: 2, y: -2)
                        }
                    }
                }
                .buttonStyle(.plain)
                .accessibilityLabel(composeText.isEmpty ? "切换到输入框" : "切换到输入框，有未发送草稿")

                if keyboardState.showsDismissButton {
                    Button {
                        Haptics.lightTap()
                        dismissAllKeyboards()
                    } label: {
                        Image(systemName: "keyboard.chevron.compact.down")
                            .font(.callout.weight(.medium))
                            .foregroundStyle(.primary)
                            .frame(width: 34, height: 34)
                            .background(
                                KumuTheme.secondarySurface,
                                in: RoundedRectangle(cornerRadius: 10, style: .continuous)
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: 10, style: .continuous)
                                    .strokeBorder(KumuTheme.border, lineWidth: 1)
                            )
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("收起键盘")
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 7)
        }
        .frame(minHeight: Self.singleRowBarHeight)
    }

    private var developerKeyRow: some View {
        HStack(spacing: 6) {
            keyButton("Esc", key: "escape")
            keyButton("↑", key: "up")
            keyButton("↓", key: "down")
            keyButton("⏎", key: "enter", tint: KumuTheme.accent)
            Divider().frame(height: 16)
            keyButton("Tab", key: "tab")
            rawKeyButton("⇧Tab", bytes: Data("\u{1B}[Z".utf8))
            keyButton("Ctrl-C", key: "ctrl-c", tint: KumuTheme.statusFailed)
            Divider().frame(height: 16)
            keyButton("PgUp", key: "pageup")
            keyButton("PgDn", key: "pagedown")
            keyButton("←", key: "left")
            keyButton("→", key: "right")
            rawKeyButton("Ctrl-D", bytes: Data([0x04]))
        }
    }

    private var composeBar: some View {
        let showDismissButton = keyboardState.showsDismissButton
        return HStack(alignment: .bottom, spacing: 8) {
            Button {
                Haptics.lightTap()
                if showDismissButton {
                    dismissAllKeyboards()
                } else {
                    focusDirectTerminal()
                }
            } label: {
                Image(systemName: showDismissButton ? "keyboard.chevron.compact.down" : "keyboard")
                    .font(.callout.weight(.medium))
                    .foregroundStyle(.primary)
                    .frame(width: 34, height: 34)
                    .background(
                        KumuTheme.secondarySurface,
                        in: RoundedRectangle(cornerRadius: 10, style: .continuous)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                            .strokeBorder(KumuTheme.border, lineWidth: 1)
                    )
                    .contentTransition(.symbolEffect(.replace))
            }
            .buttonStyle(.plain)
            .accessibilityLabel(showDismissButton ? "收起键盘" : "直连终端键盘")

            TextField("输入回复或 /命令…", text: $composeText, axis: .vertical)
                .focused($isComposeFocused)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .font(.subheadline)
                .lineLimit(1...4)
                .submitLabel(.send)
                .onSubmit {
                    sendCompose()
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(
                    KumuTheme.secondarySurface,
                    in: RoundedRectangle(cornerRadius: 12, style: .continuous)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .strokeBorder(KumuTheme.border, lineWidth: 1)
                )

            Button {
                sendCompose()
            } label: {
                Image(systemName: "arrow.up.circle.fill")
                    .font(.system(size: 30))
                    .foregroundStyle(composeText.isEmpty ? Color.secondary.opacity(0.45) : KumuTheme.accent)
            }
            .buttonStyle(.plain)
            .disabled(composeText.isEmpty)
            .accessibilityLabel("发送")
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 7)
        .frame(minHeight: Self.singleRowBarHeight)
    }

    private func keyButton(_ label: String, key: String, tint: Color = .primary) -> some View {
        keyCapsule(label, tint: tint) {
            Haptics.lightTap()
            sendKey(key)
        }
    }

    private func rawKeyButton(_ label: String, bytes: Data, tint: Color = .primary) -> some View {
        keyCapsule(label, tint: tint) {
            Haptics.lightTap()
            controller.scrollToBottom()
            sendRawBytes(bytes)
        }
    }

    private func keyCapsule(
        _ label: String,
        tint: Color,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Text(label)
                .font(.caption.monospaced().weight(.semibold))
                .foregroundStyle(tint)
                .frame(minWidth: 30, minHeight: 30)
                .padding(.horizontal, 8)
                .background(
                    KumuTheme.secondarySurface,
                    in: RoundedRectangle(cornerRadius: 8, style: .continuous)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(KumuTheme.border, lineWidth: 1)
                )
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    // MARK: - Pinch to Zoom Font Size

    private var pinchToZoomGesture: some Gesture {
        MagnifyGesture()
            .onChanged { value in
                if pinchBaseFontSize == nil {
                    pinchBaseFontSize = appState.terminalFontSize
                }
                guard let base = pinchBaseFontSize else { return }
                let scaled = (base * Double(value.magnification)).rounded()
                let clamped = min(20, max(9, scaled))
                if clamped != appState.terminalFontSize {
                    appState.terminalFontSize = clamped
                    Haptics.selection()
                    triggerFontToast()
                }
            }
            .onEnded { _ in
                pinchBaseFontSize = nil
            }
    }

    private func adjustFontSize(by delta: Double) {
        setFontSize(min(20, max(9, appState.terminalFontSize + delta)))
    }

    private func setFontSize(_ size: Double) {
        Haptics.selection()
        appState.terminalFontSize = size
        triggerFontToast()
    }

    private func triggerFontToast() {
        fontToastTask?.cancel()
        withAnimation(.easeOut(duration: 0.15)) {
            showFontSizeToast = true
        }
        fontToastTask = Task {
            try? await Task.sleep(for: .milliseconds(900))
            guard !Task.isCancelled else { return }
            withAnimation(.easeIn(duration: 0.2)) {
                showFontSizeToast = false
            }
        }
    }

    // MARK: - Terminal Lifecycle & RPC Actions

    private func switchToPane(_ newPaneId: UInt64) {
        guard newPaneId != activePaneId else { return }
        Haptics.selection()
        let oldPaneId = activePaneId
        detach(paneId: oldPaneId)
        committedPaneId = nil
        controller.attachGate.reset()
        controller.resetForReattach()
        paneMode = .terminal
        artifactList = nil
        artifactError = nil
        gitChanges = nil
        gitCommits = []
        gitBranch = ""
        gitIsRepo = true
        hasMoreCommits = false
        gitError = nil
        activePaneId = newPaneId
    }

    private func loadArtifacts() async {
        guard appState.isConnected, !isLoadingArtifacts else { return }
        let pane = livePane
        isLoadingArtifacts = true
        artifactError = nil
        defer { isLoadingArtifacts = false }
        do {
            let res = try await appState.client.artifactList(
                projectId: pane.project,
                agent: pane.agent,
                sessionId: pane.agentSessionId
            )
            if activePaneId == pane.id {
                artifactList = res
            }
        } catch {
            if activePaneId == pane.id {
                artifactError = error.localizedDescription
            }
        }
    }

    private func loadGitChanges() async {
        guard appState.isConnected, !isLoadingGitChanges else { return }
        let pane = livePane
        isLoadingGitChanges = true
        gitError = nil
        defer { isLoadingGitChanges = false }
        do {
            let res = try await appState.client.gitChanges(projectId: pane.project)
            if activePaneId == pane.id {
                gitChanges = res
                gitIsRepo = res.isRepo
                gitBranch = res.branch
            }
        } catch {
            if activePaneId == pane.id {
                gitError = error.localizedDescription
            }
        }
    }

    private func loadGitCommits(reset: Bool) async {
        guard appState.isConnected else { return }
        let pane = livePane
        isLoadingGitCommits = true
        defer { isLoadingGitCommits = false }
        let offset = reset ? 0 : gitCommits.count
        do {
            let res = try await appState.client.gitLog(projectId: pane.project, limit: 50, offset: offset)
            if activePaneId == pane.id {
                gitIsRepo = res.isRepo
                if !res.branch.isEmpty {
                    gitBranch = res.branch
                }
                if reset {
                    gitCommits = res.commits
                } else {
                    gitCommits.append(contentsOf: res.commits)
                }
                hasMoreCommits = res.hasMore
            }
        } catch {
            if activePaneId == pane.id {
                gitError = error.localizedDescription
            }
        }
    }

    private func dismissAllKeyboards() {
        isComposeFocused = false
        controller.dismissKeyboard()
        // Synchronously resign SwiftUI's multi-line TextField backing responder
        // (`isComposeFocused = false` applies asynchronously). Guard against
        // presented covers (e.g. DiffViewer's comment sheet) so we never dismiss
        // an unrelated responder above this pane.
        if selectedArtifact == nil && selectedDiff == nil {
            UIApplication.shared.sendAction(
                #selector(UIResponder.resignFirstResponder),
                to: nil,
                from: nil,
                for: nil
            )
        }
        keyboardState.clearFocus()
    }

    private func focusDirectTerminal() {
        isComposeFocused = false
        if controller.focusKeyboardProgrammatically() {
            keyboardState.setTerminalFocused(true)
        }
    }

    private func focusComposeFromDirectMode() {
        keyboardState.setComposeFocused(true)
        isComposeFocused = true
    }

    private func attach(
        paneId: UInt64,
        waitForLayoutSettle: Bool = true,
        allowIdenticalSkip: Bool = true
    ) async {
        attachAttempt &+= 1
        let attempt = attachAttempt
        let existingGrid = controller.currentGridSize()
        let mode = TerminalAttachGate.attachMode(
            for: paneId,
            committedPaneId: committedPaneId,
            hasLaidOutGrid: existingGrid != nil
        )

        attachRpcCompleted = false
        attachSnapshotCommitted = false
        attachSpinnerTask?.cancel()
        attachSpinnerTask = nil
        snapshotRevealFallbackTask?.cancel()
        snapshotRevealFallbackTask = nil

        if mode == .initial {
            isAttaching = true
            showAttachingSpinner = false
            attachSpinnerTask = Task {
                try? await Task.sleep(for: .milliseconds(180))
                guard !Task.isCancelled, attachAttempt == attempt, isAttaching else { return }
                showAttachingSpinner = true
            }
        } else {
            // Same pane re-attaching after reconnect: keep the previous screen
            // visible with no opaque cover or "syncing" spinner.
            isAttaching = false
            showAttachingSpinner = false
        }

        guard appState.isConnected else {
            // Stay on the current view (covered for initial attach, visible for
            // seamless reconnect); a successful (re)connect bumps
            // `reconnectGeneration`, which re-runs this task.
            return
        }
        isAttached = false
        lastSentSize = nil
        errorMessage = nil

        let terminalController = controller
        terminalController.attachGate.begin(
            attempt: attempt,
            mode: mode,
            allowIdenticalSkip: allowIdenticalSkip
        )
        if mode == .initial {
            terminalController.resetForReattach()
        }

        terminalController.onSnapshotCommitted = { committedAttempt in
            markSnapshotCommitted(for: committedAttempt, paneId: paneId)
        }
        appState.registerTerminalHandler(paneId: paneId) { [weak terminalController] frame in
            guard let terminalController else { return }
            switch terminalController.attachGate.accept(frame, attempt: attempt) {
            case .ignore:
                break
            case .applyInitialSnapshot(let payload):
                terminalController.receive(payload) {
                    Task { @MainActor in
                        // Give SwiftTerm one display frame after parsing the
                        // snapshot so Metal/CoreGraphics presents populated
                        // cells before the opaque cover fades away.
                        try? await Task.sleep(for: .milliseconds(24))
                        terminalController.onSnapshotCommitted?(attempt)
                    }
                }
            case .replaceSnapshotAtomically(let payload):
                terminalController.replaceWithSnapshot(payload) {
                    Task { @MainActor in
                        terminalController.onSnapshotCommitted?(attempt)
                    }
                }
            case .skipIdenticalSnapshot:
                Task { @MainActor in
                    terminalController.onSnapshotCommitted?(attempt)
                }
            case .appendOutput(let payload):
                terminalController.receive(payload)
            }
        }
        // Attaching with the settled phone grid means the desktop resizes once
        // *before* taking the snapshot, avoiding a follow-up resize redraw.
        let grid: (cols: Int, rows: Int)?
        if mode == .seamless {
            grid = existingGrid ?? controller.currentGridSize()
        } else if waitForLayoutSettle {
            grid = await waitForStableGridSize()
        } else {
            grid = existingGrid ?? controller.currentGridSize()
        }
        guard !Task.isCancelled, activePaneId == paneId, attachAttempt == attempt else { return }
        do {
            let result = try await appState.client.paneAttach(
                paneId: paneId,
                cols: grid?.cols,
                rows: grid?.rows
            )
            guard !Task.isCancelled, activePaneId == paneId, attachAttempt == attempt else { return }
            sizeLabel = "\(result.cols)×\(result.rows)"
            lastSentSize = (Int(result.cols), Int(result.rows))
            isAttached = true
            attachRpcCompleted = true
            if attachSnapshotCommitted {
                committedPaneId = paneId
                revealTerminal(for: attempt)
            } else {
                // Fallback so an empty/dropped snapshot can never keep the
                // cover up or keep output gated indefinitely.
                snapshotRevealFallbackTask = Task {
                    try? await Task.sleep(for: .milliseconds(400))
                    guard !Task.isCancelled, attachAttempt == attempt else { return }
                    controller.attachGate.openOutputIfStillAwaiting(attempt: attempt)
                    if isAttached, activePaneId == paneId {
                        committedPaneId = paneId
                    }
                    revealTerminal(for: attempt)
                }
            }
            // Reconcile immediately if SwiftTerm's layout settled or changed
            // while `paneAttach` was in flight (earlier `sizeChanged` callbacks
            // are skipped while `isAttached == false`).
            if let currentGrid = controller.currentGridSize(),
               currentGrid.cols != Int(result.cols) || currentGrid.rows != Int(result.rows) {
                scheduleResize(cols: currentGrid.cols, rows: currentGrid.rows, immediate: true)
            }
        } catch {
            guard !Task.isCancelled, activePaneId == paneId, attachAttempt == attempt else { return }
            controller.attachGate.openOutputIfStillAwaiting(attempt: attempt)
            errorMessage = error.localizedDescription
            revealTerminal(for: attempt)
        }
    }

    private func markSnapshotCommitted(for attempt: UInt64, paneId: UInt64) {
        guard attachAttempt == attempt else { return }
        attachSnapshotCommitted = true
        if activePaneId == paneId {
            committedPaneId = paneId
        }
        if attachRpcCompleted {
            revealTerminal(for: attempt)
        }
    }

    private func revealTerminal(for attempt: UInt64) {
        guard attachAttempt == attempt else { return }
        attachSpinnerTask?.cancel()
        attachSpinnerTask = nil
        snapshotRevealFallbackTask?.cancel()
        snapshotRevealFallbackTask = nil
        showAttachingSpinner = false
        isAttaching = false
    }

    /// Wait for SwiftUI / NavigationStack push layout to settle so the first
    /// `pane.attach` carries the final column/row grid instead of an initial
    /// default or mid-transition navigation bar size.
    private func waitForStableGridSize() async -> (cols: Int, rows: Int)? {
        let pollInterval: Duration = .milliseconds(16)
        var lastGrid = controller.currentGridSize()
        if lastGrid == nil {
            for _ in 0..<12 {
                try? await Task.sleep(for: pollInterval)
                guard !Task.isCancelled else { return nil }
                if let grid = controller.currentGridSize() {
                    lastGrid = grid
                    break
                }
            }
        }
        guard var stableGrid = lastGrid else { return nil }

        var stableTicks = 0
        for _ in 0..<15 {
            try? await Task.sleep(for: pollInterval)
            guard !Task.isCancelled else { return nil }
            guard let current = controller.currentGridSize() else { continue }
            if current == stableGrid {
                stableTicks += 1
                if stableTicks >= 5 {
                    return stableGrid
                }
            } else {
                stableGrid = current
                stableTicks = 0
            }
        }
        return stableGrid
    }

    private func scheduleResize(cols: Int, rows: Int, immediate: Bool = false) {
        guard isAttached, cols >= 20, rows >= 5 else { return }
        if let last = lastSentSize, last.cols == cols, last.rows == rows {
            return
        }
        let targetPaneId = activePaneId
        resizeTask?.cancel()
        resizeTask = Task {
            if !immediate {
                // Debounce layout churn (rotation, pinch-to-zoom): only the final
                // grid is sent, so the TUI redraws once.
                try? await Task.sleep(for: .milliseconds(250))
            }
            guard !Task.isCancelled, isAttached, activePaneId == targetPaneId else { return }
            await applyResize(paneId: targetPaneId, cols: cols, rows: rows)
        }
    }

    @discardableResult
    private func applyResize(
        paneId: UInt64,
        cols: Int,
        rows: Int,
        waitRedraw: Bool = false
    ) async -> Bool {
        guard isAttached, activePaneId == paneId, cols >= 20, rows >= 5 else { return false }
        if let last = lastSentSize, last.cols == cols, last.rows == rows {
            return false
        }
        do {
            let res = try await appState.client.paneResize(
                paneId: paneId,
                cols: UInt16(clamping: cols),
                rows: UInt16(clamping: rows),
                waitRedraw: waitRedraw
            )
            lastSentSize = (Int(res.cols), Int(res.rows))
            sizeLabel = "\(res.cols)×\(res.rows)"
            return true
        } catch {
            errorMessage = error.localizedDescription
            return false
        }
    }

    private func detach(paneId: UInt64) {
        resizeTask?.cancel()
        resizeTask = nil
        attachSpinnerTask?.cancel()
        attachSpinnerTask = nil
        snapshotRevealFallbackTask?.cancel()
        snapshotRevealFallbackTask = nil
        controller.onSnapshotCommitted = nil
        isAttached = false
        appState.unregisterTerminalHandler(paneId: paneId)
        Task {
            try? await appState.client.paneDetach(paneId: paneId)
        }
    }

    private func sendKey(_ key: String) {
        controller.scrollToBottom()
        let paneId = activePaneId
        Task {
            do {
                _ = try await appState.client.sendKey(paneId: paneId, key: key)
                errorMessage = nil
            } catch {
                errorMessage = error.localizedDescription
                Haptics.error()
            }
        }
    }

    private func sendQuickText(_ text: String) {
        controller.scrollToBottom()
        let paneId = activePaneId
        Task {
            do {
                _ = try await appState.client.sendText(paneId: paneId, text: text, enter: true)
                errorMessage = nil
            } catch {
                errorMessage = error.localizedDescription
                Haptics.error()
            }
        }
    }

    private func sendRawBytes(_ data: Data) {
        let paneId = activePaneId
        Task {
            do {
                try await appState.client.sendInput(paneId: paneId, bytes: data)
                errorMessage = nil
            } catch {
                errorMessage = error.localizedDescription
                Haptics.error()
            }
        }
    }

    private func sendCompose() {
        let text = composeText
        guard !text.isEmpty else { return }
        Haptics.lightTap()
        composeText = ""
        let shouldDismiss = TerminalKeyboardState.shouldDismissKeyboardAfterSend(text)
        let previousGrid = (shouldDismiss && keyboardState.shouldWaitForGridExpansionOnDismiss)
            ? controller.currentGridSize()
            : nil
        let hideGenerationBeforeDismiss = keyboardState.keyboardHideGeneration
        if shouldDismiss {
            dismissAllKeyboards()
        }
        controller.scrollToBottom()
        let paneId = activePaneId
        Task {
            if shouldDismiss {
                let settledGrid = await TerminalKeyboardState.settleGridAfterKeyboardDismiss(
                    previousGrid: previousGrid,
                    dismissPhase: { @MainActor in
                        if keyboardState.keyboardHideGeneration != hideGenerationBeforeDismiss {
                            return .finished
                        }
                        return keyboardState.isKeyboardHiding ? .animating : .pending
                    }
                ) { @MainActor in
                    controller.currentGridSize()
                }
                guard handlePendingSlashSendGuard(paneId: paneId, text: text) else { return }
                if let grid = settledGrid {
                    await flushResizeBeforeSlashSend(paneId: paneId, initialGrid: grid)
                }
                guard handlePendingSlashSendGuard(paneId: paneId, text: text) else { return }
                controller.scrollToBottom()
            }
            do {
                _ = try await appState.client.sendText(paneId: paneId, text: text, enter: true)
                errorMessage = nil
            } catch {
                errorMessage = error.localizedDescription
                Haptics.error()
            }
        }
    }

    /// Synchronously applies the expanded grid and waits for the host TUI to
    /// finish its `SIGWINCH` redraw before sending a slash command, re-checking
    /// once so no late debounced `resizeTask` fires after the modal opens.
    private func flushResizeBeforeSlashSend(
        paneId: UInt64,
        initialGrid: (cols: Int, rows: Int)
    ) async {
        var targetGrid: (cols: Int, rows: Int)? = initialGrid
        for _ in 0..<2 {
            guard let grid = targetGrid, grid.cols >= 20, grid.rows >= 5 else { break }
            resizeTask?.cancel()
            resizeTask = nil
            guard lastSentSize?.cols != grid.cols || lastSentSize?.rows != grid.rows else {
                break
            }
            _ = await applyResize(
                paneId: paneId,
                cols: grid.cols,
                rows: grid.rows,
                waitRedraw: true
            )
            guard isAttached, activePaneId == paneId else { return }
            if let latest = controller.currentGridSize(),
               latest.cols != lastSentSize?.cols || latest.rows != lastSentSize?.rows
            {
                targetGrid = latest
            } else {
                resizeTask?.cancel()
                resizeTask = nil
                break
            }
        }
    }

    /// Guards delayed slash-command dispatch so pane switches or disconnects
    /// never silently swallow the already-cleared input.
    private func handlePendingSlashSendGuard(paneId: UInt64, text: String) -> Bool {
        if isAttached, activePaneId == paneId {
            return true
        }
        if activePaneId == paneId {
            if composeText.isEmpty {
                composeText = text
            }
            errorMessage = "连接已断开，命令未发送"
        } else {
            errorMessage = "已切换终端，上一条命令未发送"
        }
        if isViewVisible {
            Haptics.error()
        }
        return false
    }
}
