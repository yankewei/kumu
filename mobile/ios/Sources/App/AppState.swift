import Foundation
import Observation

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
    /// Incremented after every successful reconnect so open terminals automatically re-attach.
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

    init() {
        self.host = UserDefaults.standard.string(forKey: "kumu.host") ?? "127.0.0.1"
        self.portText = UserDefaults.standard.string(forKey: "kumu.port") ?? "9876"
        self.lastHostName = UserDefaults.standard.string(forKey: "kumu.lastHostName") ?? ""
        self.hasSavedPairing = UserDefaults.standard.bool(forKey: "kumu.hasSavedPairing")

        if let savedToken = KeychainStore.loadToken(), !savedToken.isEmpty {
            self.token = savedToken
        }

        let storedMode = UserDefaults.standard.string(forKey: "kumu.appearanceMode") ?? AppearanceMode.system.rawValue
        self.appearanceMode = AppearanceMode(rawValue: storedMode) ?? .system

        let storedFont = UserDefaults.standard.double(forKey: "kumu.terminalFontSize")
        self.terminalFontSize = storedFont >= 9 ? min(20, storedFont) : 12
    }

    var sortedPanes: [PaneSummary] {
        PaneSummary.sortForInbox(panes)
    }

    var attentionCount: Int {
        panes.filter { $0.isAgent && $0.needsAttention }.count
    }

    var canQuickReconnect: Bool {
        hasSavedPairing && !host.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !token.isEmpty
    }

    func connect() async {
        guard !isConnecting else { return }
        let port = Int(portText.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0
        reconnectTask?.cancel()
        reconnectTask = nil
        isConnecting = true
        connectionError = nil
        defer { isConnecting = false }

        await installClientHandlers()

        do {
            let info = try await client.connect(host: host, port: port, token: token)
            self.hostInfo = info
            self.lastHostName = info.name
            self.hasSavedPairing = true
            KeychainStore.saveToken(token)
            self.isConnected = true
            self.isInWorkspace = true
            self.isReconnecting = false
            self.lastError = nil
            Haptics.success()
            await refreshPanes()
            startPolling()
        } catch {
            self.isConnected = false
            self.hostInfo = nil
            self.connectionError = error.localizedDescription
            Haptics.error()
        }
    }

    func connect(with rawLink: String) async {
        guard let parsed = ConnectLink.parse(rawLink) else {
            connectionError = "无效的 Kumu 配对链接或二维码。"
            Haptics.error()
            return
        }
        self.host = parsed.host
        self.portText = String(parsed.port)
        self.token = parsed.token
        await connect()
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

        let port = Int(portText.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0
        await installClientHandlers()

        do {
            let info = try await client.connect(host: host, port: port, token: token)
            self.hostInfo = info
            self.lastHostName = info.name
            self.isConnected = true
            self.isReconnecting = false
            self.connectionError = nil
            self.lastError = nil
            self.reconnectGeneration += 1
            await refreshPanes()
            startPolling()
        } catch {
            self.isConnected = false
            self.isReconnecting = false
            self.lastError = "重连失败：\(error.localizedDescription)"
        }
    }

    func handleSceneDidBecomeActive() {
        guard isInWorkspace else { return }
        if !isConnected {
            Task { await reconnectNow() }
        } else {
            Task { await refreshPanes() }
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
        hostInfo = nil
        panes = []
        projects = []
        lastError = nil
        connectionError = nil

        if forgetPairing {
            hasSavedPairing = false
            lastHostName = ""
            token = ""
            KeychainStore.deleteToken()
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
                try? await Task.sleep(for: .seconds(2))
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
            let delays: [Duration] = [.seconds(1), .seconds(2), .seconds(4)]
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
