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
    var token: String = "dev"

    var isConnecting = false
    var isConnected = false
    var hostInfo: HostInfo?
    var connectionError: String?

    var panes: [PaneSummary] = []
    var projects: [ProjectSummary] = []
    var isRefreshingPanes = false
    var isCreatingTerminal = false
    var lastError: String?

    private var pollTask: Task<Void, Never>?
    private var terminalCallbacks: [UInt64: @MainActor (BinaryFrame) -> Void] = [:]

    init() {
        self.host = UserDefaults.standard.string(forKey: "kumu.host") ?? "127.0.0.1"
        self.portText = UserDefaults.standard.string(forKey: "kumu.port") ?? "9876"
    }

    var sortedPanes: [PaneSummary] {
        PaneSummary.sortForInbox(panes)
    }

    func connect() async {
        guard !isConnecting else { return }
        let port = Int(portText.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0
        isConnecting = true
        connectionError = nil
        defer { isConnecting = false }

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

        do {
            let info = try await client.connect(host: host, port: port, token: token)
            self.hostInfo = info
            self.isConnected = true
            await refreshPanes()
            startPolling()
        } catch {
            self.isConnected = false
            self.hostInfo = nil
            self.connectionError = error.localizedDescription
        }
    }

    func connect(with rawLink: String) async {
        guard let parsed = ConnectLink.parse(rawLink) else {
            connectionError = "Invalid Kumu pairing link or QR code."
            return
        }
        self.host = parsed.host
        self.portText = String(parsed.port)
        self.token = parsed.token
        await connect()
    }

    func disconnect() async {
        pollTask?.cancel()
        pollTask = nil
        terminalCallbacks.removeAll()
        await client.disconnect()
        isConnected = false
        hostInfo = nil
        panes = []
        projects = []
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
            self.lastError = error.localizedDescription
        }
    }

    func createTerminal(projectId: Int64? = nil) async -> PaneSummary? {
        guard isConnected, !isCreatingTerminal else { return nil }
        isCreatingTerminal = true
        defer { isCreatingTerminal = false }
        do {
            let pane = try await client.paneNew(projectId: projectId)
            await refreshPanes()
            return pane
        } catch {
            self.lastError = error.localizedDescription
            return nil
        }
    }

    func registerTerminalHandler(paneId: UInt64, handler: @escaping @MainActor (BinaryFrame) -> Void) {
        terminalCallbacks[paneId] = handler
    }

    func unregisterTerminalHandler(paneId: UInt64) {
        terminalCallbacks.removeValue(forKey: paneId)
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
        connectionError = reason
    }
}
