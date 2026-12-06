import Foundation
import Network
import Observation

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

@MainActor
@Observable
final class AppState {
    let client = KumuClient()

    var host: String {
        didSet { UserDefaults.standard.set(host, forKey: "kumu.host") }
    }
    var portText: String {
        didSet { UserDefaults.standard.set(portText, forKey: "kumu.port") }
    }
    var token: String = ""

    var remoteURLText: String {
        didSet { UserDefaults.standard.set(remoteURLText, forKey: "kumu.remoteURL") }
    }
    var remoteToken: String = ""

    var activeRoute: ConnectionRoute?
    var activeEndpoint: KumuEndpoint?

    var lastHostName: String {
        didSet { UserDefaults.standard.set(lastHostName, forKey: "kumu.lastHostName") }
    }
    var hasSavedPairing: Bool {
        didSet { UserDefaults.standard.set(hasSavedPairing, forKey: "kumu.hasSavedPairing") }
    }

    var appearanceMode: AppearanceMode {
        didSet { UserDefaults.standard.set(appearanceMode.rawValue, forKey: "kumu.appearanceMode") }
    }
    var terminalFontSize: Double {
        didSet {
            let clamped = min(20, max(9, terminalFontSize))
            if clamped != terminalFontSize {
                terminalFontSize = clamped
            }
            UserDefaults.standard.set(clamped, forKey: "kumu.terminalFontSize")
        }
    }

    var isConnecting = false
    var isConnected = false
    /// Stays true once user enters the workspace until they explicitly disconnect,
    /// so transient background disconnects show a reconnect banner instead of kicking back to ConnectView.
    var isInWorkspace = false
    var isReconnecting = false
    /// Incremented after every successful reconnect so open terminals and artifacts automatically refresh.
    var reconnectGeneration: Int = 0

    var hostInfo: HostInfo?
    var connectionError: String?

    var panes: [PaneSummary] = []
    var projects: [ProjectSummary] = []
    var isRefreshingPanes = false
    var isCreatingTerminal = false
    var lastError: String?

    private var pollTask: Task<Void, Never>?
    private var reconnectTask: Task<Void, Never>?
    private var terminalCallbacks: [UInt64: @MainActor (BinaryFrame) -> Void] = [:]

    private let pathMonitor = NWPathMonitor()
    private let pathQueue = DispatchQueue(label: "one.kumu.mobile.path-monitor")
    private(set) var isCellularNetwork = false
    private var lastPathSignature: String?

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

        startPathMonitor()
    }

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

    var savedAddressSummary: String {
        var parts: [String] = []
        if let lan = lanEndpoint {
            parts.append(lan.displayAddress)
        }
        if let remote = remoteEndpoint {
            parts.append(remote.displayAddress)
        }
        return parts.joined(separator: " · ")
    }

    var sortedPanes: [PaneSummary] {
        PaneSummary.sortForInbox(panes)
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
        isConnecting = true
        connectionError = nil
        defer { isConnecting = false }

        await installClientHandlers()

        let candidates = orderedCandidates(lan: lan, remote: remote)
        var lastErr: Error?

        for (route, endpoint, tok, timeout) in candidates {
            do {
                let info = try await client.connect(endpoint: endpoint, token: tok, timeoutSeconds: timeout)
                self.hostInfo = info
                self.lastHostName = info.name
                self.activeRoute = route
                self.activeEndpoint = endpoint
                if persistOnSuccess {
                    self.hasSavedPairing = true
                    if !effectiveLanToken.isEmpty { KeychainStore.saveToken(effectiveLanToken) }
                    if !effectiveRemoteToken.isEmpty { KeychainStore.saveRemoteToken(effectiveRemoteToken) }
                }
                self.isConnected = true
                self.isInWorkspace = true
                self.isReconnecting = false
                self.lastError = nil
                Haptics.success()
                await refreshPanes()
                startPolling()
                return true
            } catch {
                lastErr = error
            }
        }

        self.isConnected = false
        self.hostInfo = nil
        self.activeRoute = nil
        self.activeEndpoint = nil
        self.connectionError = lastErr?.localizedDescription ?? "无法连接到桌面端 Kumu。"
        Haptics.error()
        return false
    }

    func reconnectNow() async {
        guard isInWorkspace, !isConnected, !isConnecting else { return }
        reconnectTask?.cancel()
        reconnectTask = nil
        isReconnecting = true
        isConnecting = true
        defer {
            isConnecting = false
        }

        await installClientHandlers()

        let lan: (KumuEndpoint, String)? = lanEndpoint.flatMap { effectiveLanToken.isEmpty ? nil : ($0, effectiveLanToken) }
        let remote: (KumuEndpoint, String)? = remoteEndpoint.flatMap { effectiveRemoteToken.isEmpty ? nil : ($0, effectiveRemoteToken) }
        let candidates = orderedCandidates(lan: lan, remote: remote)

        var lastErr: Error?
        for (route, endpoint, tok, timeout) in candidates {
            do {
                let info = try await client.connect(endpoint: endpoint, token: tok, timeoutSeconds: timeout)
                self.hostInfo = info
                self.lastHostName = info.name
                self.activeRoute = route
                self.activeEndpoint = endpoint
                self.isConnected = true
                self.isReconnecting = false
                self.connectionError = nil
                self.lastError = nil
                self.reconnectGeneration += 1
                await refreshPanes()
                startPolling()
                return
            } catch {
                lastErr = error
            }
        }

        self.isConnected = false
        self.isReconnecting = false
        self.activeRoute = nil
        self.activeEndpoint = nil
        self.lastError = "重连失败：\(lastErr?.localizedDescription ?? "桌面端不可达")"
    }

    func handleSceneDidBecomeActive() {
        guard isInWorkspace else { return }
        if !isConnected {
            Task { await reconnectNow() }
        } else {
            Task {
                do {
                    try await client.ping(timeoutSeconds: 3)
                    await refreshPanes()
                } catch {
                    await client.disconnect()
                    handleDisconnect(reason: "连接已失效，正在重连")
                }
            }
        }
    }

    func disconnect(forgetPairing: Bool = false) async {
        pollTask?.cancel()
        pollTask = nil
        reconnectTask?.cancel()
        reconnectTask = nil
        terminalCallbacks.removeAll()
        await client.disconnect()
        isConnected = false
        isInWorkspace = false
        isReconnecting = false
        activeRoute = nil
        activeEndpoint = nil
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
        }
    }

    func refreshPanes() async {
        guard isConnected, !isRefreshingPanes else { return }
        isRefreshingPanes = true
        defer { isRefreshingPanes = false }
        do {
            async let paneFetch = client.paneList()
            async let projectFetch = client.projectList()
            let (list, projectList) = try await (paneFetch, projectFetch)
            self.panes = list
            self.projects = projectList
            self.lastError = nil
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
        }
    }

    func createTerminal(projectId: Int64? = nil) async -> PaneSummary? {
        guard isConnected, !isCreatingTerminal else { return nil }
        isCreatingTerminal = true
        defer { isCreatingTerminal = false }
        do {
            let pane = try await client.paneNew(projectId: projectId)
            Haptics.lightTap()
            await refreshPanes()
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
            _ = try await client.sendKey(paneId: paneId, key: key)
            Haptics.lightTap()
            await refreshPanes()
        } catch {
            self.lastError = error.localizedDescription
            Haptics.error()
        }
    }

    func sendQuickText(paneId: UInt64, text: String, enter: Bool = true) async {
        guard isConnected else { return }
        do {
            _ = try await client.sendText(paneId: paneId, text: text, enter: enter)
            Haptics.lightTap()
            await refreshPanes()
        } catch {
            self.lastError = error.localizedDescription
            Haptics.error()
        }
    }

    func registerTerminalHandler(paneId: UInt64, handler: @escaping @MainActor (BinaryFrame) -> Void) {
        terminalCallbacks[paneId] = handler
    }

    func unregisterTerminalHandler(paneId: UInt64) {
        terminalCallbacks.removeValue(forKey: paneId)
    }

    private func orderedCandidates(
        lan: (KumuEndpoint, String)?,
        remote: (KumuEndpoint, String)?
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
            // On Wi-Fi: prefer LAN with a fast timeout when a remote fallback exists.
            let lanTimeout: Double = remote != nil ? 2.2 : 6.0
            if let (ep, tok) = lan {
                list.append((.lan, ep, tok, lanTimeout))
            }
            if let (ep, tok) = remote {
                list.append((.remote, ep, tok, 8))
            }
        }
        return list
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
                if !self.isConnected {
                    await self.reconnectNow()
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
        await client.setFrameHandler { [weak self] frame in
            Task { @MainActor [weak self] in
                self?.terminalCallbacks[frame.paneId]?(frame)
            }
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
                let interval: Duration = self?.activeRoute == .remote ? .seconds(4) : .seconds(2)
                try? await Task.sleep(for: interval)
                guard !Task.isCancelled else { break }
                await self?.refreshPanes()
            }
        }
    }

    private func handleDisconnect(reason: String) {
        pollTask?.cancel()
        pollTask = nil
        isConnected = false
        hostInfo = nil
        activeRoute = nil

        if isInWorkspace {
            lastError = "与桌面端断开连接"
            scheduleAutoReconnect()
        } else {
            connectionError = reason
        }
    }

    private func scheduleAutoReconnect() {
        reconnectTask?.cancel()
        reconnectTask = Task { [weak self] in
            let delays: [Duration] = [.seconds(1), .seconds(2), .seconds(4), .seconds(8)]
            for delay in delays {
                guard !Task.isCancelled else { return }
                try? await Task.sleep(for: delay)
                guard !Task.isCancelled, let self, self.isInWorkspace, !self.isConnected else { return }
                await self.reconnectNow()
                if self.isConnected { return }
            }
        }
    }
}
