import Foundation

public enum KumuClientError: Error, LocalizedError {
    case invalidURL
    case notConnected
    case disconnected(String)
    case missingResult
    case rpc(RpcErrorPayload)

    public var errorDescription: String? {
        switch self {
        case .invalidURL:
            return "Invalid host or port."
        case .notConnected:
            return "Not connected to Kumu host."
        case .disconnected(let reason):
            return "Disconnected: \(reason)"
        case .missingResult:
            return "Empty RPC result from host."
        case .rpc(let payload):
            return payload.message
        }
    }
}

/// WebSocket JSON-RPC + Binary PTY stream client.
public actor KumuClient {
    private var session: URLSession?
    private var socket: URLSessionWebSocketTask?
    private var receiveTask: Task<Void, Never>?
    private var nextId: UInt64 = 1
    private var pending: [UInt64: CheckedContinuation<Data, Error>] = [:]
    private var frameHandler: (@Sendable (BinaryFrame) -> Void)?
    private var disconnectHandler: (@Sendable (String) -> Void)?

    public init() {}

    public func setFrameHandler(_ handler: (@Sendable (BinaryFrame) -> Void)?) {
        self.frameHandler = handler
    }

    public func setDisconnectHandler(_ handler: (@Sendable (String) -> Void)?) {
        self.disconnectHandler = handler
    }

    public func connect(host: String, port: Int, token: String) async throws -> HostInfo {
        disconnect()

        let trimmedHost = host.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedHost.isEmpty, port > 0, port <= 65535 else {
            throw KumuClientError.invalidURL
        }
        guard let url = URL(string: "ws://\(trimmedHost):\(port)/") else {
            throw KumuClientError.invalidURL
        }

        var request = URLRequest(url: url)
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")

        let config = URLSessionConfiguration.default
        config.waitsForConnectivity = false
        let urlSession = URLSession(configuration: config)
        let ws = urlSession.webSocketTask(with: request)
        self.session = urlSession
        self.socket = ws
        ws.resume()

        receiveTask = Task { [weak self] in
            await self?.receiveLoop(ws)
        }

        do {
            return try await hostInfo()
        } catch {
            disconnect()
            throw error
        }
    }

    public func disconnect() {
        receiveTask?.cancel()
        receiveTask = nil
        socket?.cancel(with: .normalClosure, reason: nil)
        socket = nil
        session?.invalidateAndCancel()
        session = nil
        let waiting = pending
        pending.removeAll()
        for (_, cont) in waiting {
            cont.resume(throwing: KumuClientError.disconnected("Connection closed"))
        }
    }

    public func hostInfo() async throws -> HostInfo {
        try await call(method: "host.info", params: EmptyParams())
    }

    public func paneList() async throws -> [PaneSummary] {
        let res: PaneListResult = try await call(method: "pane.list", params: EmptyParams())
        return res.panes
    }

    public func projectList() async throws -> [ProjectSummary] {
        let res: ProjectListResult = try await call(method: "project.list", params: EmptyParams())
        return res.projects
    }

    public func paneNew(projectId: Int64? = nil) async throws -> PaneSummary {
        try await call(method: "pane.new", params: PaneNewParams(project: projectId))
    }

    public func paneAttach(paneId: UInt64) async throws -> AttachResult {
        try await call(method: "pane.attach", params: PaneIdParams(pane: paneId))
    }

    public func paneDetach(paneId: UInt64) async throws {
        let _: DetachResult = try await call(method: "pane.detach", params: PaneIdParams(pane: paneId))
    }

    public func paneResize(paneId: UInt64, cols: UInt16, rows: UInt16) async throws -> ResizeResult {
        try await call(
            method: "pane.resize",
            params: PaneResizeParams(pane: paneId, cols: cols, rows: rows)
        )
    }

    public func sendText(paneId: UInt64, text: String, enter: Bool = true) async throws -> SendResult {
        try await call(
            method: "pane.send",
            params: PaneSendParams(pane: paneId, text: text, enter: enter)
        )
    }

    public func sendKey(paneId: UInt64, key: String) async throws -> PaneSummary {
        try await call(method: "pane.key", params: PaneKeyParams(pane: paneId, key: key))
    }

    /// Send raw terminal input bytes (UTF-8 or VT escape sequences) over Binary frame.
    public func sendInput(paneId: UInt64, bytes: Data) async throws {
        guard let socket else { throw KumuClientError.notConnected }
        guard !bytes.isEmpty else { return }
        let frame = BinaryFrame(kind: .input, paneId: paneId, payload: bytes).encode()
        try await socket.send(.data(frame))
    }

    private func call<Params: Encodable, ResultType: Decodable>(
        method: String,
        params: Params
    ) async throws -> ResultType {
        guard let socket else { throw KumuClientError.notConnected }
        let id = nextId
        nextId += 1

        let envelope = RpcRequestEnvelope(id: id, method: method, params: params)
        let data = try JSONEncoder().encode(envelope)
        guard let text = String(data: data, encoding: .utf8) else {
            throw KumuClientError.missingResult
        }

        let rawResponse: Data = try await withCheckedThrowingContinuation { continuation in
            pending[id] = continuation
            Task {
                do {
                    try await socket.send(.string(text))
                } catch {
                    self.failPending(id: id, error: error)
                }
            }
        }

        let decoded = try JSONDecoder().decode(RpcResponseEnvelope<ResultType>.self, from: rawResponse)
        if let err = decoded.error {
            throw KumuClientError.rpc(err)
        }
        guard let result = decoded.result else {
            throw KumuClientError.missingResult
        }
        return result
    }

    private func failPending(id: UInt64, error: Error) {
        if let cont = pending.removeValue(forKey: id) {
            cont.resume(throwing: error)
        }
    }

    private func receiveLoop(_ ws: URLSessionWebSocketTask) async {
        while !Task.isCancelled {
            do {
                let message = try await ws.receive()
                switch message {
                case .string(let text):
                    if let data = text.data(using: .utf8),
                       let peek = try? JSONDecoder().decode(RpcIdPeek.self, from: data),
                       let cont = pending.removeValue(forKey: peek.id) {
                        cont.resume(returning: data)
                    }
                case .data(let data):
                    if let frame = BinaryFrame.decode(data) {
                        frameHandler?(frame)
                    }
                @unknown default:
                    break
                }
            } catch {
                if !Task.isCancelled {
                    let message = error.localizedDescription
                    let waiting = pending
                    pending.removeAll()
                    for (_, cont) in waiting {
                        cont.resume(throwing: KumuClientError.disconnected(message))
                    }
                    disconnectHandler?(message)
                }
                break
            }
        }
    }
}
