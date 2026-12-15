import Foundation
import Network
import Observation
import UIKit

enum ForegroundResumeAction: Equatable, Sendable {
    /// Returning from `.inactive` (notification center, control center, system sheet)
    /// while still connected: resume polling without probing or reconnecting.
    case none
    /// Returning from `.background` while the socket still appears connected:
    /// run a short-timeout ping and immediately silent-reconnect if dead.
    case probeThenReconnectIfDead
    /// Connection is known dead or needs fresh recovery on foreground entry:
    /// start reconnecting immediately without waiting for backoff sleep.
    case reconnectImmediately(cancelInFlight: Bool, silent: Bool)
}

/// Pure lifecycle state machine governing foreground/background connection recovery.
struct ForegroundResumeState: Equatable, Sendable {
    var isForeground: Bool = true
    var didEnterBackground: Bool = false
    var needsResumeReconnect: Bool = false

    mutating func handleSceneInactive() {
        isForeground = false
    }

    /// Returns `true` when the app should request a bounded iOS background task
    /// to keep an active terminal WebSocket alive across brief app switches.
    mutating func handleSceneBackground(
        isInWorkspace: Bool,
        isTerminalActive: Bool,
        isConnected: Bool
    ) -> Bool {
        isForeground = false
        didEnterBackground = true
        return isInWorkspace && isTerminalActive && isConnected
    }

    mutating func handleBackgroundGraceExpired() {
        needsResumeReconnect = true
    }

    /// Records a disconnect. Returns `true` when foreground auto-reconnect should
    /// be scheduled, or `false` when in the background (defer until foreground).
    mutating func handleDisconnect() -> Bool {
        if !isForeground {
            needsResumeReconnect = true
            return false
        }
        return true
    }

    mutating func handleSceneActive(
        isInWorkspace: Bool,
        isConnected: Bool,
        isConnecting: Bool
    ) -> ForegroundResumeAction {
        let cameFromBackground = didEnterBackground
        let hadPendingReconnect = needsResumeReconnect
        isForeground = true
        didEnterBackground = false
        needsResumeReconnect = false

        guard isInWorkspace else { return .none }

        if !isConnected {
            if cameFromBackground || hadPendingReconnect {
                return .reconnectImmediately(cancelInFlight: isConnecting, silent: true)
            }
            if isConnecting {
                return .none
            }
            return .reconnectImmediately(cancelInFlight: false, silent: false)
        }

        if cameFromBackground || hadPendingReconnect {
            return .probeThenReconnectIfDead
        }
        return .none
    }

    mutating func resetForManualDisconnect() {
        didEnterBackground = false
        needsResumeReconnect = false
    }
}

enum ConnectionRoute: String, Equatable, Sendable {
    case lan
    case remote

    var displayName: String {
        switch self {
        case .lan: return "局域网"
        case .remote: return "远程"
        }
    }
}

/// Thread-safe delivery of binary PTY frames from the WebSocket receive loop to
/// the visible terminal, without hopping through the main actor per chunk.
private final class FrameRouter: @unchecked Sendable {
    private let lock = NSLock()
    private var handlers: [UInt64: @Sendable (BinaryFrame) -> Void] = [:]

    func set(_ handler: (@Sendable (BinaryFrame) -> Void)?, for paneId: UInt64) {
        lock.lock()
        handlers[paneId] = handler
        lock.unlock()
    }

    func remove(_ paneId: UInt64) {
        lock.lock()
        handlers.removeValue(forKey: paneId)
        lock.unlock()
    }

    func removeAll() {
        lock.lock()
        handlers.removeAll()
        lock.unlock()
    }

    func dispatch(_ frame: BinaryFrame) {
        lock.lock()
        let handler = handlers[frame.paneId]
        lock.unlock()
        handler?(frame)
    }
}

@MainActor
@Observable
final class AppState {
    let client = KumuClient()

    var host: String {
        didSet { persist(host, forKey: "kumu.host") }
    }
    var portText: String {
        didSet { persist(portText, forKey: "kumu.port") }
    }
    var token: String = ""

    var remoteURLText: String {
        didSet { persist(remoteURLText, forKey: "kumu.remoteURL") }
    }
    var remoteToken: String = ""

    var activeRoute: ConnectionRoute?
    var activeEndpoint: KumuEndpoint?

    var lastHostName: String {
        didSet { persist(lastHostName, forKey: "kumu.lastHostName") }
    }
    var hasSavedPairing: Bool {
        didSet { persist(hasSavedPairing, forKey: "kumu.hasSavedPairing") }
    }

    var appearanceMode: AppearanceMode {
        didSet { persist(appearanceMode.rawValue, forKey: "kumu.appearanceMode") }
    }
    var terminalFontSize: Double {
        didSet {
            let clamped = min(20, max(9, terminalFontSize))
            if clamped != terminalFontSize {
                terminalFontSize = clamped
            }
            persist(clamped, forKey: "kumu.terminalFontSize")
        }
    }

    var isConnecting = false
    var isConnected = false
    /// Stays true once the workspace is entered until the user explicitly
    /// disconnects, so transient background disconnects show a reconnect banner
    /// instead of kicking back to ConnectView. Persisted separately from the
    /// pairing so an explicit "断开连接" is not undone by the next launch.
    /// With a saved pairing it is restored during `init`, which makes cold
    /// launch land straight in the inbox (served from the last cached snapshot)
    /// while reconnecting.
    var isInWorkspace = false {
        didSet { persist(isInWorkspace, forKey: "kumu.isInWorkspace") }
    }
    var isReconnecting = false
    /// True during the brief grace window of a foreground-resume reconnect so
    /// the red disconnect banner does not flash on every app switch.
    var isSilentReconnecting = false
    /// Incremented after every successful reconnect so open terminals and artifacts automatically refresh.
    var reconnectGeneration: Int = 0

    var shouldShowDisconnectedBanner: Bool {
        !isConnected && !isSilentReconnecting
    }

    var hostInfo: HostInfo?
    var connectionError: String?

    /// The last snapshot from the desktop, sorted once per change so views and
    /// filters never re-sort the list on every body evaluation.
    var panes: [PaneSummary] = [] {
        didSet {
            guard panes != oldValue else { return }
            rebuildDerivedState()
            scheduleCacheWrite()
        }
    }
    var projects: [ProjectSummary] = [] {
        didSet {
            guard projects != oldValue else { return }
            scheduleCacheWrite()
        }
    }
    private(set) var sortedPanes: [PaneSummary] = []

    var isRefreshingPanes = false
    var isCreatingTerminal = false
    var lastError: String?
    /// A pane requested by a deep link (notification tap), consumed by the
    /// inbox once pane data is available.
    var pendingDeepLinkPaneId: UInt64?

    /// Whether the app is in the foreground. Polling pauses in the background
    /// instead of waking the network every couple of seconds.
    private(set) var isForeground = true
    /// A terminal is on screen: live bytes flow over the PTY subscription, so
    /// the inbox poll can back off.
    private(set) var isTerminalActive = false

    private var resumeState = ForegroundResumeState()
    private var backgroundTaskId: UIBackgroundTaskIdentifier = .invalid
    private var backgroundTaskToken: UInt64 = 0
    private var activeClientGeneration: UInt64?
    private var connectAttemptId: UInt64 = 0
    private var activeConnectTask: Task<Void, Never>?
    private var foregroundProbeTask: Task<Void, Never>?
    private var silentBannerTask: Task<Void, Never>?
    private var pollTask: Task<Void, Never>?
    private var reconnectTask: Task<Void, Never>?
    private var refreshAfterSendTask: Task<Void, Never>?
    private var cacheWriteTask: Task<Void, Never>?
    private var hasLoadedProjects = false
    private var pendingForceProjects = false
    /// Bumped on local pane/project mutations so an older in-flight snapshot
    /// response is discarded and retried instead of resurrecting removed rows.
    private var snapshotVersion: UInt64 = 0
    private let frameRouter = FrameRouter()

    private let pathMonitor = NWPathMonitor()
    private let pathQueue = DispatchQueue(label: "one.kumu.mobile.path-monitor")
    private(set) var isCellularNetwork = false
    private var lastPathSignature: String?

    #if DEBUG
    /// UI preview hooks seed fake credentials/snapshots; keep them out of
    /// UserDefaults and the on-disk cache.
    private var suppressPersistence = false
    /// Lightweight lifecycle test hooks; production code always uses `client`
    /// and `UIApplication.shared` directly.
    var testConnectOverride: ((KumuEndpoint, String, Double) async throws -> (HostInfo, UInt64))?
    var testPingOverride: ((Double) async throws -> Void)?
    var testDisconnectOverride: ((UInt64?) async -> Void)?
    var testRefreshAfterConnectOverride: (() async -> Void)?
    var testBeginBackgroundTaskOverride: ((String, @escaping () -> Void) -> UIBackgroundTaskIdentifier)?
    var testEndBackgroundTaskOverride: ((UIBackgroundTaskIdentifier) -> Void)?
    #endif

    private func persist(_ value: Any?, forKey key: String) {
        #if DEBUG
        if suppressPersistence { return }
        #endif
        UserDefaults.standard.set(value, forKey: key)
    }

    init() {
        self.host = UserDefaults.standard.string(forKey: "kumu.host") ?? ""
        self.portText = UserDefaults.standard.string(forKey: "kumu.port") ?? "9876"
        self.remoteURLText = UserDefaults.standard.string(forKey: "kumu.remoteURL") ?? ""
        self.lastHostName = UserDefaults.standard.string(forKey: "kumu.lastHostName") ?? ""
        self.hasSavedPairing = UserDefaults.standard.bool(forKey: "kumu.hasSavedPairing")

        if let savedToken = KeychainStore.loadToken(), !savedToken.isEmpty {
            self.token = savedToken
        }
        if let savedRemoteToken = KeychainStore.loadRemoteToken(), !savedRemoteToken.isEmpty {
            self.remoteToken = savedRemoteToken
        }

        let storedMode = UserDefaults.standard.string(forKey: "kumu.appearanceMode") ?? AppearanceMode.system.rawValue
        self.appearanceMode = AppearanceMode(rawValue: storedMode) ?? .system

        let storedFont = UserDefaults.standard.double(forKey: "kumu.terminalFontSize")
        self.terminalFontSize = storedFont >= 9 ? min(20, storedFont) : 12

        // Restore the last inbox snapshot so launch paints content immediately.
        if let cached = Self.loadCachedSnapshot() {
            self.panes = cached.panes
            self.projects = cached.projects
        }
        #if DEBUG
        applyUIPreviewIfNeeded()
        #endif
        // Older installs predate the persisted flag: treat a saved pairing as
        // "wants the workspace", but keep an explicit disconnect sticky.
        let storedWorkspace = UserDefaults.standard.object(forKey: "kumu.isInWorkspace") as? Bool
        self.isInWorkspace = (storedWorkspace ?? hasSavedPairing)
            && hasSavedPairing
            && canQuickReconnect
        rebuildDerivedState()
        startPathMonitor()
    }

    #if DEBUG
    /// Isolated in-memory `AppState` for concurrency/lifecycle unit tests.
    /// Does not read or write UserDefaults/Keychain and does not start `NWPathMonitor`.
    init(forTesting: Bool) {
        self.suppressPersistence = forTesting
        self.host = "192.168.1.20"
        self.portText = "9876"
        self.token = "test-lan-token"
        self.remoteURLText = ""
        self.remoteToken = ""
        self.lastHostName = "Test Mac"
        self.hasSavedPairing = true
        self.appearanceMode = .system
        self.terminalFontSize = 12
        self.isInWorkspace = true
        rebuildDerivedState()
    }

    func seedConnectedForTesting(generation: UInt64, route: ConnectionRoute = .lan) {
        isInWorkspace = true
        isConnected = true
        isConnecting = false
        isReconnecting = false
        isSilentReconnecting = false
        activeRoute = route
        activeClientGeneration = generation
    }
    #endif

    #if DEBUG
    /// Local UI verification hook (`KUMU_UI_PREVIEW=inbox*`): seeds a fake
    /// saved pairing plus representative panes/projects so the inbox, its
    /// settings sheet, and a pushed terminal can be screenshotted without a
    /// live desktop. `bootstrap()` skips its reconnect when already
    /// "connected", but the scene-active ping still fails and flips the
    /// preview into the disconnected banner — harmless for screenshots.
    /// Inert in release builds. Persistence stays suppressed for the whole
    /// preview session so neither defaults nor the snapshot cache are touched,
    /// and nothing here starts the poll task.
    private func applyUIPreviewIfNeeded() {
        let raw = ProcessInfo.processInfo.environment["KUMU_UI_PREVIEW"] ?? ""
        guard raw.hasPrefix("inbox") || raw == "terminal" else { return }
        suppressPersistence = true

        host = "192.168.1.20"
        portText = "9876"
        token = "preview-lan-token"
        remoteURLText = "https://relay.kumu.one/d/preview"
        remoteToken = "preview-remote-token"
        lastHostName = "MacBook Pro"
        hasSavedPairing = true
        isConnected = true
        hostInfo = HostInfo(
            name: "MacBook Pro",
            version: "0.1.71",
            protocolVersion: 1,
            pid: 4242,
            platform: "Darwin"
        )

        projects = [
            ProjectSummary(id: 1, name: "kumu", path: "/Users/you/kumu", selected: true),
            ProjectSummary(id: 2, name: "opencode", path: "/Users/you/opencode", selected: false),
            ProjectSummary(id: 3, name: "design-system", path: "/Users/you/design-system", selected: false),
        ]

        func pane(
            _ id: UInt64,
            project: Int64,
            projectName: String,
            title: String,
            command: String,
            agent: String?,
            tab: String?,
            state: String,
            attention: String?,
            unread: Bool = false
        ) -> PaneSummary {
            PaneSummary(
                id: id,
                project: project,
                projectName: projectName,
                title: title,
                command: command,
                cwd: "/Users/you/\(projectName)",
                agent: agent,
                focused: false,
                selected: project == 1,
                projectPath: "/Users/you/\(projectName)",
                agentSessionId: nil,
                tabName: tab,
                state: state,
                attention: attention,
                unread: unread,
                cols: 120,
                rows: 38,
                exited: false
            )
        }

        panes = [
            pane(1, project: 1, projectName: "kumu", title: "修复终端错位", command: "claude", agent: "claude", tab: "主会话", state: "waiting", attention: "permission", unread: true),
            pane(2, project: 1, projectName: "kumu", title: "写发布说明", command: "codex", agent: "codex", tab: "docs", state: "waiting", attention: "input"),
            pane(3, project: 1, projectName: "kumu", title: "运行测试套件", command: "opencode", agent: "opencode", tab: "ci", state: "running", attention: nil),
            pane(4, project: 2, projectName: "opencode", title: "重构插件系统", command: "pi", agent: "pi", tab: "feature/plugin", state: "running", attention: nil, unread: true),
            pane(5, project: 2, projectName: "opencode", title: "整理周报", command: "claude", agent: "claude", tab: nil, state: "completed", attention: nil),
            pane(6, project: 1, projectName: "kumu", title: "zsh", command: "zsh", agent: nil, tab: "shell", state: "idle", attention: nil),
            pane(7, project: 2, projectName: "opencode", title: "迁移构建脚本", command: "codex", agent: "codex", tab: "build", state: "failed", attention: nil),
        ]
    }

    /// Local UI verification hook (`KUMU_UI_PREVIEW=returning`) for the saved
    /// host state of ConnectView. Seeded credentials remain in memory only.
    func applyConnectUIPreviewIfNeeded() {
        let raw = ProcessInfo.processInfo.environment["KUMU_UI_PREVIEW"] ?? ""
        guard raw == "returning", !canQuickReconnect else { return }
        suppressPersistence = true
        lastHostName = "MacBook Pro"
        host = "192.168.1.20"
        portText = "9876"
        token = "preview-lan-token"
        remoteURLText = "https://relay.kumu.one/d/preview"
        remoteToken = "preview-remote-token"
        hasSavedPairing = true
    }
    #endif

    var lanEndpoint: KumuEndpoint? {
        let trimmedHost = host.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedHost.isEmpty,
              let port = Int(portText.trimmingCharacters(in: .whitespacesAndNewlines)),
              port > 0, port <= 65535 else {
            return nil
        }
        return KumuEndpoint(scheme: "ws", host: trimmedHost, port: port)
    }

    var remoteEndpoint: KumuEndpoint? {
        KumuEndpoint.parseURL(remoteURLText, defaultSecure: true)
    }

    var effectiveLanToken: String {
        token.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// The desktop issues a separate public token for outer-network traffic, so a
    /// missing remote token must not silently fall back to the LAN token: the
    /// server rejects LAN credentials on proxied requests.
    var effectiveRemoteToken: String {
        remoteToken.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    var attentionCount: Int {
        panes.filter { $0.isAgent && $0.needsAttention }.count
    }

    var hasLanCredentials: Bool {
        lanEndpoint != nil && !effectiveLanToken.isEmpty
    }

    var hasRemoteCredentials: Bool {
        remoteEndpoint != nil && !effectiveRemoteToken.isEmpty
    }

    var preferredConnectRoute: ConnectionRoute? {
        if isCellularNetwork {
            if hasRemoteCredentials { return .remote }
            if hasLanCredentials { return .lan }
            return nil
        } else {
            if hasLanCredentials { return .lan }
            if hasRemoteCredentials { return .remote }
            return nil
        }
    }

    var canQuickReconnect: Bool {
        hasSavedPairing && (hasLanCredentials || hasRemoteCredentials)
    }

    /// Called once when the first workspace view appears. Cold launch restores
    /// the cached inbox instantly and connects here instead of waiting for a tap.
    func bootstrap() async {
        #if DEBUG
        // Simulator/dev hook: skip the system "open in Kumu?" prompt when a URL
        // is supplied at launch (`SIMCTL_CHILD_KUMU_CONNECT_URL=...`).
        if let raw = ProcessInfo.processInfo.environment["KUMU_CONNECT_URL"],
           !raw.isEmpty,
           !isConnected {
            if let rawPane = ProcessInfo.processInfo.environment["KUMU_OPEN_PANE"],
               let paneId = UInt64(rawPane) {
                pendingDeepLinkPaneId = paneId
            }
            await connect(with: raw)
            return
        }
        #endif
        guard isInWorkspace, !isConnected, !isConnecting else { return }
        await reconnectNow()
        if !isConnected {
            scheduleAutoReconnect()
        }
    }

    /// `kumu://pane/<id>` jumps straight to one terminal; every other Kumu link
    /// is a pairing link.
    func handleOpenURL(_ url: URL) {
        if let paneId = Self.paneId(from: url) {
            pendingDeepLinkPaneId = paneId
            return
        }
        Task { await connect(with: url.absoluteString) }
    }

    private static func paneId(from url: URL) -> UInt64? {
        guard url.scheme?.lowercased() == "kumu", url.host?.lowercased() == "pane" else {
            return nil
        }
        let path = url.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        if let id = UInt64(path) {
            return id
        }
        let query = URLComponents(url: url, resolvingAgainstBaseURL: false)?
            .queryItems?
            .first(where: { $0.name == "id" })?
            .value
        return query.flatMap(UInt64.init)
    }

    func connect() async {
        await connectSmart(
            lan: lanEndpoint.flatMap { effectiveLanToken.isEmpty ? nil : ($0, effectiveLanToken) },
            remote: remoteEndpoint.flatMap { effectiveRemoteToken.isEmpty ? nil : ($0, effectiveRemoteToken) },
            persistOnSuccess: true
        )
    }

    func connect(with rawLink: String) async {
        guard let parsed = ConnectLink.parse(rawLink) else {
            connectionError = "无效的 Kumu 配对链接或二维码。"
            Haptics.error()
            return
        }
        let candidateLan: (KumuEndpoint, String)? = {
            if let ep = parsed.lanEndpoint, let tok = parsed.lanToken, !tok.isEmpty {
                return (ep, tok)
            }
            return nil
        }()
        let candidateRemote: (KumuEndpoint, String)? = {
            if let ep = parsed.remoteEndpoint, let tok = parsed.remoteToken, !tok.isEmpty {
                return (ep, tok)
            }
            return nil
        }()
        let succeeded = await connectSmart(
            lan: candidateLan,
            remote: candidateRemote,
            persistOnSuccess: false
        )
        // Only overwrite saved pairing credentials after a verified connection.
        if succeeded {
            if let (ep, tok) = candidateLan {
                self.host = ep.host
                self.portText = String(ep.port ?? 9876)
                self.token = tok
                KeychainStore.saveToken(tok)
            } else if candidateRemote != nil {
                self.host = ""
                self.token = ""
                KeychainStore.deleteToken()
            }
            if let (ep, tok) = candidateRemote {
                self.remoteURLText = ep.httpBaseURL?.absoluteString ?? ep.displayAddress
                self.remoteToken = tok
                KeychainStore.saveRemoteToken(tok)
            } else if candidateLan != nil {
                self.remoteURLText = ""
                self.remoteToken = ""
                KeychainStore.deleteRemoteToken()
            }
            self.hasSavedPairing = true
        }
    }

    @discardableResult
    private func connectSmart(
        lan: (KumuEndpoint, String)?,
        remote: (KumuEndpoint, String)?,
        persistOnSuccess: Bool
    ) async -> Bool {
        guard !isConnecting else { return false }
        guard lan != nil || remote != nil else {
            connectionError = "请先填写主机地址与访问令牌。"
            Haptics.error()
            return false
        }

        reconnectTask?.cancel()
        reconnectTask = nil
        activeConnectTask?.cancel()
        activeConnectTask = nil
        foregroundProbeTask?.cancel()
        foregroundProbeTask = nil
        cancelSilentReconnectBannerGrace()
        connectAttemptId &+= 1
        let attempt = connectAttemptId
        isConnecting = true
        connectionError = nil
        defer {
            if connectAttemptId == attempt {
                isConnecting = false
            }
        }

        await installClientHandlers()

        let candidates = orderedCandidates(lan: lan, remote: remote)
        var lastErr: Error?

        for (route, endpoint, tok, timeout) in candidates {
            guard !Task.isCancelled, connectAttemptId == attempt else { return false }
            do {
                let (info, connectedGen) = try await performConnect(
                    endpoint: endpoint,
                    token: tok,
                    timeoutSeconds: timeout
                )
                guard !Task.isCancelled, connectAttemptId == attempt else {
                    await performDisconnect(expectedGeneration: connectedGen)
                    return false
                }
                self.hostInfo = info
                self.lastHostName = info.name
                self.activeRoute = route
                self.activeEndpoint = endpoint
                self.activeClientGeneration = connectedGen
                if persistOnSuccess {
                    self.hasSavedPairing = true
                    if !effectiveLanToken.isEmpty { KeychainStore.saveToken(effectiveLanToken) }
                    if !effectiveRemoteToken.isEmpty { KeychainStore.saveRemoteToken(effectiveRemoteToken) }
                }
                self.isConnected = true
                self.isInWorkspace = true
                self.isReconnecting = false
                self.isSilentReconnecting = false
                self.lastError = nil
                self.reconnectGeneration += 1
                Haptics.success()
                await performRefreshAfterConnect()
                startPolling()
                return true
            } catch {
                lastErr = error
            }
        }

        guard connectAttemptId == attempt else { return false }
        self.isConnected = false
        self.hostInfo = nil
        self.activeRoute = nil
        self.activeEndpoint = nil
        self.activeClientGeneration = nil
        self.connectionError = lastErr?.localizedDescription ?? "无法连接到桌面端 Kumu。"
        Haptics.error()
        return false
    }

    func reconnectNow(
        cancelInFlight: Bool = false,
        silent: Bool = false,
        scheduleRetryOnFailure: Bool = false,
        fromBackoffLoop: Bool = false
    ) async {
        guard !Task.isCancelled, isInWorkspace, !isConnected else { return }
        if isConnecting && !cancelInFlight {
            return
        }

        if !fromBackoffLoop {
            reconnectTask?.cancel()
            reconnectTask = nil
        }
        foregroundProbeTask?.cancel()
        foregroundProbeTask = nil

        connectAttemptId &+= 1
        let attempt = connectAttemptId
        isReconnecting = true
        isConnecting = true
        if silent {
            armSilentReconnectBannerGrace(for: attempt)
        } else {
            cancelSilentReconnectBannerGrace()
        }
        defer {
            if connectAttemptId == attempt {
                isConnecting = false
                isReconnecting = false
                activeConnectTask = nil
                if !isConnected && isForeground {
                    cancelSilentReconnectBannerGrace()
                }
            }
        }

        if cancelInFlight {
            await performDisconnect(expectedGeneration: nil)
            guard !Task.isCancelled, connectAttemptId == attempt, isForeground, isInWorkspace else {
                if !isForeground && isInWorkspace {
                    resumeState.needsResumeReconnect = true
                }
                return
            }
        }

        await installClientHandlers()
        guard !Task.isCancelled, connectAttemptId == attempt, isForeground, isInWorkspace else {
            if !isForeground && isInWorkspace {
                resumeState.needsResumeReconnect = true
            }
            return
        }

        let lan: (KumuEndpoint, String)? = lanEndpoint.flatMap { effectiveLanToken.isEmpty ? nil : ($0, effectiveLanToken) }
        let remote: (KumuEndpoint, String)? = remoteEndpoint.flatMap { effectiveRemoteToken.isEmpty ? nil : ($0, effectiveRemoteToken) }
        let candidates = orderedCandidates(lan: lan, remote: remote)

        var lastErr: Error?
        for (route, endpoint, tok, timeout) in candidates {
            guard !Task.isCancelled, connectAttemptId == attempt, isForeground, isInWorkspace else {
                if !isForeground && isInWorkspace {
                    resumeState.needsResumeReconnect = true
                }
                return
            }
            do {
                let (info, connectedGen) = try await performConnect(
                    endpoint: endpoint,
                    token: tok,
                    timeoutSeconds: timeout
                )
                guard !Task.isCancelled, connectAttemptId == attempt, isForeground, isInWorkspace else {
                    await performDisconnect(expectedGeneration: connectedGen)
                    if !isForeground && isInWorkspace {
                        resumeState.needsResumeReconnect = true
                    }
                    return
                }
                self.hostInfo = info
                self.lastHostName = info.name
                self.activeRoute = route
                self.activeEndpoint = endpoint
                self.activeClientGeneration = connectedGen
                self.isConnected = true
                self.isReconnecting = false
                self.cancelSilentReconnectBannerGrace()
                self.connectionError = nil
                self.lastError = nil
                self.reconnectGeneration += 1
                await performRefreshAfterConnect()
                if connectAttemptId == attempt, isConnected {
                    startPolling()
                }
                return
            } catch {
                lastErr = error
            }
        }

        guard connectAttemptId == attempt else { return }
        self.isConnected = false
        self.isReconnecting = false
        self.activeRoute = nil
        self.activeEndpoint = nil
        self.activeClientGeneration = nil
        if isForeground && isInWorkspace {
            self.cancelSilentReconnectBannerGrace()
            self.lastError = "重连失败：\(lastErr?.localizedDescription ?? "桌面端不可达")"
            if scheduleRetryOnFailure {
                scheduleAutoReconnect()
            }
        } else if isInWorkspace {
            resumeState.needsResumeReconnect = true
        }
    }

    func handleSceneWillResignActive() {
        resumeState.handleSceneInactive()
        isForeground = false
        if foregroundProbeTask != nil {
            foregroundProbeTask?.cancel()
            foregroundProbeTask = nil
            // An in-flight foreground probe was interrupted before completing;
            // re-verify or reconnect on returning to `.active`.
            if isInWorkspace {
                resumeState.needsResumeReconnect = true
            }
        }
    }

    func handleSceneDidEnterBackground() {
        let shouldKeepAlive = resumeState.handleSceneBackground(
            isInWorkspace: isInWorkspace,
            isTerminalActive: isTerminalActive,
            isConnected: isConnected
        )
        isForeground = false
        // Stop foreground backoff retries, probes, and banner grace timers while
        // backgrounded; recovery will run cleanly on returning to `.active`.
        reconnectTask?.cancel()
        reconnectTask = nil
        foregroundProbeTask?.cancel()
        foregroundProbeTask = nil
        silentBannerTask?.cancel()
        silentBannerTask = nil

        // Cancel any in-flight connect attempt so it cannot finish in the
        // background and bump `reconnectGeneration` or mutate desktop PTY state.
        if isConnecting || isReconnecting || activeConnectTask != nil {
            connectAttemptId &+= 1
            let backgroundFenceAttempt = connectAttemptId
            activeConnectTask?.cancel()
            activeConnectTask = nil
            isConnecting = false
            isReconnecting = false
            if isInWorkspace {
                resumeState.needsResumeReconnect = true
                isSilentReconnecting = true
            }
            Task { [weak self] in
                guard let self, self.connectAttemptId == backgroundFenceAttempt, !self.isForeground else {
                    return
                }
                await self.performDisconnect(expectedGeneration: nil)
            }
        }

        if shouldKeepAlive {
            beginBackgroundKeepAliveTask()
        } else {
            endBackgroundKeepAliveTask()
        }
    }

    func handleSceneDidBecomeActive() {
        endBackgroundKeepAliveTask()
        let action = resumeState.handleSceneActive(
            isInWorkspace: isInWorkspace,
            isConnected: isConnected,
            isConnecting: isConnecting
        )
        isForeground = true

        switch action {
        case .none:
            if isConnected {
                cancelSilentReconnectBannerGrace()
            }
        case .reconnectImmediately(let cancelInFlight, let silent):
            launchReconnect(cancelInFlight: cancelInFlight, silent: silent)
        case .probeThenReconnectIfDead:
            foregroundProbeTask?.cancel()
            let probeAttempt = connectAttemptId
            let probedGeneration = activeClientGeneration
            foregroundProbeTask = Task { [weak self] in
                guard let self else { return }
                defer {
                    if self.connectAttemptId == probeAttempt {
                        self.foregroundProbeTask = nil
                    }
                }
                do {
                    try await self.performPing(timeoutSeconds: 1.5)
                    guard !Task.isCancelled, self.isConnected, self.isForeground,
                          self.connectAttemptId == probeAttempt else { return }
                    await self.performRefreshAfterProbe()
                } catch {
                    guard !Task.isCancelled, self.isInWorkspace,
                          self.connectAttemptId == probeAttempt else { return }
                    self.pollTask?.cancel()
                    self.pollTask = nil
                    self.isSilentReconnecting = true
                    self.isConnected = false
                    self.hostInfo = nil
                    self.activeRoute = nil
                    self.activeClientGeneration = nil
                    if !self.isForeground {
                        // Probe failed while leaving foreground (e.g. `.inactive`);
                        // mark recovery needed so the next `.active` reconnects.
                        self.resumeState.needsResumeReconnect = true
                        await self.performDisconnect(expectedGeneration: probedGeneration)
                        return
                    }
                    await self.performDisconnect(expectedGeneration: probedGeneration)
                    guard !Task.isCancelled, self.isInWorkspace, self.isForeground,
                          self.connectAttemptId == probeAttempt else {
                        if !self.isInWorkspace {
                            self.cancelSilentReconnectBannerGrace()
                        } else if !self.isForeground {
                            self.resumeState.needsResumeReconnect = true
                        }
                        return
                    }
                    self.launchReconnect(cancelInFlight: true, silent: true)
                }
            }
        }
    }

    func setForeground(_ active: Bool) {
        isForeground = active
        resumeState.isForeground = active
    }

    func setTerminalActive(_ active: Bool) {
        guard isTerminalActive != active else { return }
        isTerminalActive = active
    }

    func disconnect(forgetPairing: Bool = false) async {
        endBackgroundKeepAliveTask()
        resumeState.resetForManualDisconnect()
        connectAttemptId &+= 1
        activeConnectTask?.cancel()
        activeConnectTask = nil
        foregroundProbeTask?.cancel()
        foregroundProbeTask = nil
        cancelSilentReconnectBannerGrace()
        pollTask?.cancel()
        pollTask = nil
        reconnectTask?.cancel()
        reconnectTask = nil
        refreshAfterSendTask?.cancel()
        refreshAfterSendTask = nil
        cacheWriteTask?.cancel()
        cacheWriteTask = nil
        frameRouter.removeAll()
        await performDisconnect(expectedGeneration: nil)
        isConnected = false
        isConnecting = false
        isInWorkspace = false
        isReconnecting = false
        activeRoute = nil
        activeEndpoint = nil
        activeClientGeneration = nil
        hostInfo = nil
        panes = []
        projects = []
        lastError = nil
        connectionError = nil

        if forgetPairing {
            hasSavedPairing = false
            lastHostName = ""
            host = ""
            remoteURLText = ""
            token = ""
            remoteToken = ""
            KeychainStore.deleteToken()
            KeychainStore.deleteRemoteToken()
            Self.clearCachedSnapshot()
        }
    }

    /// Refreshes pane state in one round trip. `project.list` only changes when
    /// the desktop opens/closes projects, so it is fetched on reconnect and on
    /// explicit pull-to-refresh instead of on every poll.
    func refreshPanes(forceProjects: Bool = false) async {
        guard isConnected else { return }
        if isRefreshingPanes {
            pendingForceProjects = pendingForceProjects || forceProjects
            return
        }
        isRefreshingPanes = true
        defer { isRefreshingPanes = false }
        var force = forceProjects || pendingForceProjects || !hasLoadedProjects
        while isConnected {
            pendingForceProjects = false
            let versionAtStart = snapshotVersion
            do {
                async let paneFetch = client.paneList()
                var projectList: [ProjectSummary]?
                if force {
                    projectList = try await client.projectList()
                }
                let list = try await paneFetch

                guard versionAtStart == snapshotVersion else {
                    // A local mutation landed while this snapshot was in
                    // flight: drop the stale response and fetch again.
                    force = force || pendingForceProjects
                    continue
                }

                // Only publish real changes: replacing an equal array would still
                // invalidate every observing SwiftUI view twice a second.
                if list != panes {
                    panes = list
                }
                if let projectList {
                    hasLoadedProjects = true
                    if projectList != projects {
                        projects = projectList
                    }
                }
                lastError = nil
            } catch {
                if let clientError = error as? KumuClientError {
                    switch clientError {
                    case .timedOut, .disconnected, .notConnected:
                        await client.disconnect()
                        handleDisconnect(reason: clientError.localizedDescription)
                        return
                    case .invalidURL, .missingResult, .rpc:
                        break
                    }
                }
                self.lastError = error.localizedDescription
                return
            }
            if pendingForceProjects {
                force = true
                continue
            }
            break
        }
    }

    func createTerminal(projectId: Int64? = nil) async -> PaneSummary? {
        guard isConnected, !isCreatingTerminal else { return nil }
        isCreatingTerminal = true
        defer { isCreatingTerminal = false }
        do {
            let pane = try await client.paneNew(projectId: projectId)
            apply(pane)
            Haptics.lightTap()
            await refreshPanes(forceProjects: true)
            return pane
        } catch {
            self.lastError = error.localizedDescription
            Haptics.error()
            return nil
        }
    }

    func sendQuickKey(paneId: UInt64, key: String) async {
        guard isConnected else { return }
        do {
            let pane = try await client.sendKey(paneId: paneId, key: key)
            apply(pane)
            Haptics.lightTap()
            scheduleRefreshAfterSend()
        } catch {
            self.lastError = error.localizedDescription
            Haptics.error()
        }
    }

    func closePane(paneId: UInt64) async {
        guard isConnected else { return }
        do {
            let result = try await client.paneClose(paneId: paneId)
            if result.closed {
                panes.removeAll { $0.id == paneId }
                snapshotVersion &+= 1
            }
            Haptics.mediumTap()
            scheduleRefreshAfterSend()
        } catch {
            self.lastError = error.localizedDescription
            Haptics.error()
        }
    }

    func removeProject(projectId: Int64) async {
        guard isConnected else { return }
        do {
            let result = try await client.projectRemove(projectId: projectId)
            let removed = Set(result.removedProjects)
            panes.removeAll { removed.contains($0.project) }
            projects.removeAll { removed.contains($0.id) }
            snapshotVersion &+= 1
            Haptics.mediumTap()
            await refreshPanes(forceProjects: true)
        } catch {
            self.lastError = error.localizedDescription
            Haptics.error()
        }
    }

    func sendQuickText(paneId: UInt64, text: String, enter: Bool = true) async {
        guard isConnected else { return }
        do {
            let result = try await client.sendText(paneId: paneId, text: text, enter: enter)
            apply(result.pane)
            Haptics.lightTap()
            scheduleRefreshAfterSend()
        } catch {
            self.lastError = error.localizedDescription
            Haptics.error()
        }
    }

    /// Hook-driven state changes land a moment after the keystroke, so refresh
    /// once shortly after instead of a full poll round trip per tap.
    private func scheduleRefreshAfterSend() {
        refreshAfterSendTask?.cancel()
        refreshAfterSendTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(450))
            guard !Task.isCancelled, let self else { return }
            await self.refreshPanes()
        }
    }

    func registerTerminalHandler(paneId: UInt64, handler: @escaping @Sendable (BinaryFrame) -> Void) {
        frameRouter.set(handler, for: paneId)
    }

    func unregisterTerminalHandler(paneId: UInt64) {
        frameRouter.remove(paneId)
    }

    // MARK: - Local snapshot + cache

    private func apply(_ pane: PaneSummary) {
        if let index = panes.firstIndex(where: { $0.id == pane.id }) {
            guard panes[index] != pane else { return }
            panes[index] = pane
        } else {
            panes = panes + [pane]
        }
        snapshotVersion &+= 1
    }

    private func rebuildDerivedState() {
        sortedPanes = PaneSummary.sortForInbox(panes)
    }

    private struct CachedSnapshot {
        let panes: [PaneSummary]
        let projects: [ProjectSummary]
    }

    private static func loadCachedSnapshot() -> CachedSnapshot? {
        let defaults = UserDefaults.standard
        guard let paneData = defaults.data(forKey: "kumu.cachedPanes"),
              let paneList = try? JSONDecoder().decode([PaneSummary].self, from: paneData) else {
            return nil
        }
        let projectList: [ProjectSummary]
        if let projectData = defaults.data(forKey: "kumu.cachedProjects"),
           let decoded = try? JSONDecoder().decode([ProjectSummary].self, from: projectData) {
            projectList = decoded
        } else {
            projectList = []
        }
        return CachedSnapshot(panes: paneList, projects: projectList)
    }

    private func scheduleCacheWrite() {
        #if DEBUG
        if suppressPersistence { return }
        #endif
        cacheWriteTask?.cancel()
        cacheWriteTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(1))
            guard !Task.isCancelled, let self else { return }
            self.writeCache()
        }
    }

    private func writeCache() {
        #if DEBUG
        if suppressPersistence { return }
        #endif
        let defaults = UserDefaults.standard
        if let data = try? JSONEncoder().encode(panes) {
            defaults.set(data, forKey: "kumu.cachedPanes")
        }
        if let data = try? JSONEncoder().encode(projects) {
            defaults.set(data, forKey: "kumu.cachedProjects")
        }
    }

    private static func clearCachedSnapshot() {
        let defaults = UserDefaults.standard
        defaults.removeObject(forKey: "kumu.cachedPanes")
        defaults.removeObject(forKey: "kumu.cachedProjects")
    }

    // MARK: - Networking internals

    /// Candidate ordering used by both initial connect and reconnect.
    /// Extracted as a static helper for deterministic unit testing.
    nonisolated static func orderedCandidates(
        lan: (KumuEndpoint, String)?,
        remote: (KumuEndpoint, String)?,
        isCellularNetwork: Bool
    ) -> [(ConnectionRoute, KumuEndpoint, String, Double)] {
        var list: [(ConnectionRoute, KumuEndpoint, String, Double)] = []
        if isCellularNetwork {
            if let (ep, tok) = remote {
                list.append((.remote, ep, tok, 8))
            }
            if let (ep, tok) = lan {
                list.append((.lan, ep, tok, 3))
            }
        } else {
            // On Wi-Fi: prefer LAN with a tight 1.0s timeout when a remote fallback
            // exists so external Wi-Fi reconnects do not stall for multiple seconds.
            let lanTimeout: Double = remote != nil ? 1.0 : 6.0
            if let (ep, tok) = lan {
                list.append((.lan, ep, tok, lanTimeout))
            }
            if let (ep, tok) = remote {
                list.append((.remote, ep, tok, 8))
            }
        }
        return list
    }

    private func orderedCandidates(
        lan: (KumuEndpoint, String)?,
        remote: (KumuEndpoint, String)?
    ) -> [(ConnectionRoute, KumuEndpoint, String, Double)] {
        Self.orderedCandidates(lan: lan, remote: remote, isCellularNetwork: isCellularNetwork)
    }

    func launchReconnect(cancelInFlight: Bool, silent: Bool) {
        if cancelInFlight {
            activeConnectTask?.cancel()
            activeConnectTask = nil
        } else if isConnecting {
            return
        }
        activeConnectTask = Task { [weak self] in
            await self?.reconnectNow(
                cancelInFlight: cancelInFlight,
                silent: silent,
                scheduleRetryOnFailure: true
            )
        }
    }

    private func armSilentReconnectBannerGrace(for attempt: UInt64) {
        silentBannerTask?.cancel()
        isSilentReconnecting = true
        silentBannerTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(900))
            guard !Task.isCancelled, let self, self.connectAttemptId == attempt, !self.isConnected else {
                return
            }
            self.isSilentReconnecting = false
        }
    }

    private func cancelSilentReconnectBannerGrace() {
        silentBannerTask?.cancel()
        silentBannerTask = nil
        isSilentReconnecting = false
    }

    private func performConnect(
        endpoint: KumuEndpoint,
        token: String,
        timeoutSeconds: Double
    ) async throws -> (HostInfo, UInt64) {
        #if DEBUG
        if let override = testConnectOverride {
            return try await override(endpoint, token, timeoutSeconds)
        }
        #endif
        let info = try await client.connect(endpoint: endpoint, token: token, timeoutSeconds: timeoutSeconds)
        let gen = await client.currentGeneration
        return (info, gen)
    }

    private func performPing(timeoutSeconds: Double) async throws {
        #if DEBUG
        if let override = testPingOverride {
            try await override(timeoutSeconds)
            return
        }
        #endif
        try await client.ping(timeoutSeconds: timeoutSeconds)
    }

    private func performDisconnect(expectedGeneration: UInt64?) async {
        #if DEBUG
        if let override = testDisconnectOverride {
            await override(expectedGeneration)
            return
        }
        #endif
        if let expectedGeneration {
            await client.disconnect(ifGeneration: expectedGeneration)
        } else {
            await client.disconnect()
        }
    }

    private func performRefreshAfterConnect() async {
        #if DEBUG
        if let override = testRefreshAfterConnectOverride {
            await override()
            return
        }
        #endif
        await refreshPanes(forceProjects: true)
    }

    private func performRefreshAfterProbe() async {
        #if DEBUG
        if let override = testRefreshAfterConnectOverride {
            await override()
            return
        }
        #endif
        await refreshPanes()
    }

    private func beginBackgroundKeepAliveTask() {
        endBackgroundKeepAliveTask()
        backgroundTaskToken &+= 1
        let token = backgroundTaskToken
        let expectedGen = activeClientGeneration
        let beginAction: (String, @escaping () -> Void) -> UIBackgroundTaskIdentifier
        #if DEBUG
        beginAction = testBeginBackgroundTaskOverride ?? { name, handler in
            UIApplication.shared.beginBackgroundTask(withName: name, expirationHandler: handler)
        }
        #else
        beginAction = { name, handler in
            UIApplication.shared.beginBackgroundTask(withName: name, expirationHandler: handler)
        }
        #endif
        backgroundTaskId = beginAction("KumuTerminalKeepAlive") { [weak self] in
            Task { @MainActor [weak self] in
                self?.handleBackgroundKeepAliveExpired(token: token, expectedGeneration: expectedGen)
            }
        }
    }

    private func endBackgroundKeepAliveTask() {
        backgroundTaskToken &+= 1
        guard backgroundTaskId != .invalid else { return }
        let id = backgroundTaskId
        backgroundTaskId = .invalid
        endSystemBackgroundTask(id)
    }

    private func endSystemBackgroundTask(_ id: UIBackgroundTaskIdentifier) {
        #if DEBUG
        if let override = testEndBackgroundTaskOverride {
            override(id)
            return
        }
        #endif
        UIApplication.shared.endBackgroundTask(id)
    }

    private func handleBackgroundKeepAliveExpired(token: UInt64, expectedGeneration: UInt64?) {
        guard backgroundTaskToken == token,
              backgroundTaskId != .invalid,
              !isForeground,
              resumeState.didEnterBackground else {
            return
        }
        // End the iOS background task synchronously before any async cleanup
        // to avoid watchdog termination.
        let taskId = backgroundTaskId
        backgroundTaskId = .invalid
        backgroundTaskToken &+= 1
        endSystemBackgroundTask(taskId)

        resumeState.handleBackgroundGraceExpired()
        connectAttemptId &+= 1
        activeConnectTask?.cancel()
        activeConnectTask = nil
        foregroundProbeTask?.cancel()
        foregroundProbeTask = nil
        reconnectTask?.cancel()
        reconnectTask = nil
        silentBannerTask?.cancel()
        silentBannerTask = nil
        pollTask?.cancel()
        pollTask = nil

        isConnected = false
        isConnecting = false
        isReconnecting = false
        isSilentReconnecting = isInWorkspace
        hostInfo = nil
        activeRoute = nil
        activeClientGeneration = nil

        // Generation-fenced disconnect: even if this async task executes after
        // returning to the foreground and establishing a newer connection, it
        // cannot tear down the newer socket.
        if let expectedGeneration {
            Task { [weak self] in
                await self?.performDisconnect(expectedGeneration: expectedGeneration)
            }
        }
    }

    private func startPathMonitor() {
        pathMonitor.pathUpdateHandler = { [weak self] path in
            let cellular = path.usesInterfaceType(.cellular) && !path.usesInterfaceType(.wifi)
            let wifi = path.usesInterfaceType(.wifi)
            let signature = "\(path.status == .satisfied)-\(wifi)-\(cellular)"
            Task { @MainActor [weak self] in
                guard let self else { return }
                let changed = self.lastPathSignature != nil && self.lastPathSignature != signature
                self.lastPathSignature = signature
                self.isCellularNetwork = cellular
                guard changed, self.isInWorkspace, path.status == .satisfied else { return }
                guard self.isForeground else {
                    if !self.isConnected || (cellular && self.activeRoute == .lan && self.remoteEndpoint != nil) {
                        self.resumeState.needsResumeReconnect = true
                    }
                    return
                }
                if !self.isConnected {
                    self.launchReconnect(cancelInFlight: false, silent: false)
                } else if cellular && self.activeRoute == .lan && self.remoteEndpoint != nil {
                    // Switched from Wi-Fi to cellular while on LAN; proactively pivot to remote.
                    await self.client.disconnect()
                    self.handleDisconnect(reason: "网络已切换至蜂窝数据")
                }
            }
        }
        pathMonitor.start(queue: pathQueue)
    }

    private func installClientHandlers() async {
        // The frame handler stays on the WebSocket actor's thread: the terminal
        // parses PTY bytes on its own serial queue, so no main-thread hop is
        // needed for every output chunk.
        await client.setFrameHandler { [frameRouter] frame in
            frameRouter.dispatch(frame)
        }
        await client.setDisconnectHandler { [weak self] reason in
            Task { @MainActor [weak self] in
                self?.handleDisconnect(reason: reason)
            }
        }
    }

    private func startPolling() {
        pollTask?.cancel()
        pollTask = Task { [weak self] in
            while !Task.isCancelled {
                let interval = self?.pollInterval ?? .seconds(2)
                try? await Task.sleep(for: interval)
                guard !Task.isCancelled, let self else { break }
                guard self.isForeground, self.isConnected else { continue }
                await self.refreshPanes()
            }
        }
    }

    /// Polling only keeps the inbox/status fresh; live terminal bytes arrive on
    /// the PTY subscription, so an open terminal backs the poll off.
    private var pollInterval: Duration {
        switch (activeRoute, isTerminalActive) {
        case (.remote, true): return .seconds(8)
        case (.remote, false): return .seconds(4)
        case (_, true): return .seconds(5)
        default: return .seconds(2)
        }
    }

    private func handleDisconnect(reason: String) {
        pollTask?.cancel()
        pollTask = nil
        foregroundProbeTask?.cancel()
        foregroundProbeTask = nil
        isConnected = false
        hostInfo = nil
        activeRoute = nil
        activeClientGeneration = nil

        if isInWorkspace {
            let shouldScheduleForegroundRetry = resumeState.handleDisconnect()
            if shouldScheduleForegroundRetry {
                cancelSilentReconnectBannerGrace()
                lastError = "与桌面端断开连接"
                scheduleAutoReconnect()
            } else {
                // Disconnected while inactive/backgrounded: defer reconnection
                // until foreground return and keep the banner suppressed until
                // the foreground resume grace window expires or fails.
                reconnectTask?.cancel()
                reconnectTask = nil
                isSilentReconnecting = true
                endBackgroundKeepAliveTask()
            }
        } else {
            cancelSilentReconnectBannerGrace()
            connectionError = reason
        }
    }

    private func scheduleAutoReconnect() {
        guard isForeground, isInWorkspace else { return }
        reconnectTask?.cancel()
        reconnectTask = Task { [weak self] in
            let delays: [Duration] = [.seconds(1), .seconds(2), .seconds(4), .seconds(8)]
            for delay in delays {
                guard !Task.isCancelled else { return }
                try? await Task.sleep(for: delay)
                guard !Task.isCancelled, let self, self.isForeground, self.isInWorkspace, !self.isConnected else {
                    return
                }
                await self.reconnectNow(fromBackoffLoop: true)
                if self.isConnected { return }
            }
        }
    }
}
