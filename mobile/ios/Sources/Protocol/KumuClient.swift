import Foundation

public enum KumuClientError: Error, LocalizedError {
    case invalidURL
    case notConnected
    case disconnected(String)
    case missingResult
    case timedOut
    case rpc(RpcErrorPayload)

    public var errorDescription: String? {
        switch self {
        case .invalidURL:
            return "主机地址或端口无效。"
        case .notConnected:
            return "尚未连接到桌面端 Kumu。"
        case .disconnected(let reason):
            return "连接已断开：\(reason)"
        case .missingResult:
            return "桌面端返回了空结果。"
        case .timedOut:
            return "请求超时，请稍后重试。"
        case .rpc(let payload):
            return payload.message
        }
    }
}

/// WebSocket JSON-RPC + Binary PTY stream client.
public actor KumuClient {
    private let sessionConfiguration: URLSessionConfiguration = {
        let config = URLSessionConfiguration.default
        config.waitsForConnectivity = false
        // Keep session idle timeout generous; initial connection timeout is enforced by hostInfo(timeoutSeconds:).
        config.timeoutIntervalForRequest = 60
        return config
    }()
    private var session: URLSession?
    private var socket: URLSessionWebSocketTask?
    private var receiveTask: Task<Void, Never>?
    private var connectionGeneration: UInt64 = 0
    private var nextId: UInt64 = 1
    private var pending: [UInt64: CheckedContinuation<Data, Error>] = [:]
    private var frameHandler: (@Sendable (BinaryFrame) -> Void)?
    private var disconnectHandler: (@Sendable (String) -> Void)?
    private let encoder = JSONEncoder()
    private let decoder = JSONDecoder()

    public init() {}

    public func setFrameHandler(_ handler: (@Sendable (BinaryFrame) -> Void)?) {
        self.frameHandler = handler
    }

    public func setDisconnectHandler(_ handler: (@Sendable (String) -> Void)?) {
        self.disconnectHandler = handler
    }

    public func connect(endpoint: KumuEndpoint, token: String, timeoutSeconds: Double = 8) async throws -> HostInfo {
        disconnect()

        guard let url = endpoint.webSocketURL else {
            throw KumuClientError.invalidURL
        }

        var request = URLRequest(url: url)
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")

        let config = sessionConfiguration
        let urlSession = URLSession(configuration: config)
        let ws = urlSession.webSocketTask(with: request)
        ws.maximumMessageSize = 4 * 1024 * 1024
        connectionGeneration &+= 1
        let gen = connectionGeneration
        self.session = urlSession
        self.socket = ws
        ws.resume()

        receiveTask = Task { [weak self] in
            await self?.receiveLoop(ws, generation: gen)
        }

        do {
            return try await hostInfo(timeoutSeconds: timeoutSeconds)
        } catch {
            if connectionGeneration == gen {
                disconnect()
            }
            throw error
        }
    }

    public var currentGeneration: UInt64 {
        connectionGeneration
    }

    public func disconnect() {
        connectionGeneration &+= 1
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

    /// Disconnects only when the client is still on `expected` generation so a
    /// delayed background expiry/cleanup task can never tear down a newer connection.
    public func disconnect(ifGeneration expected: UInt64) {
        guard connectionGeneration == expected else { return }
        disconnect()
    }

    public func hostInfo(timeoutSeconds: Double = 10) async throws -> HostInfo {
        try await call(method: "host.info", params: EmptyParams(), timeoutSeconds: timeoutSeconds)
    }

    public func ping(timeoutSeconds: Double = 3) async throws {
        let _: PingResult = try await call(method: "rpc.ping", params: EmptyParams(), timeoutSeconds: timeoutSeconds)
    }

    public func paneList() async throws -> [PaneSummary] {
        let res: PaneListResult = try await call(method: "pane.list", params: EmptyParams())
        return res.panes
    }

    public func projectList() async throws -> [ProjectSummary] {
        let res: ProjectListResult = try await call(method: "project.list", params: EmptyParams())
        return res.projects
    }

    public func projectRemove(projectId: Int64) async throws -> RemoveProjectResult {
        try await call(method: "project.remove", params: ProjectIdParams(project: projectId))
    }

    public func paneNew(projectId: Int64? = nil) async throws -> PaneSummary {
        try await call(method: "pane.new", params: PaneNewParams(project: projectId))
    }

    public func paneAttach(paneId: UInt64, cols: Int? = nil, rows: Int? = nil) async throws -> AttachResult {
        try await call(
            method: "pane.attach",
            params: PaneAttachParams(pane: paneId, cols: cols, rows: rows)
        )
    }

    public func paneDetach(paneId: UInt64) async throws {
        let _: DetachResult = try await call(method: "pane.detach", params: PaneIdParams(pane: paneId))
    }

    public func paneClose(paneId: UInt64) async throws -> CloseResult {
        try await call(method: "pane.close", params: PaneIdParams(pane: paneId))
    }

    public func paneResize(
        paneId: UInt64,
        cols: UInt16,
        rows: UInt16,
        waitRedraw: Bool = false
    ) async throws -> ResizeResult {
        try await call(
            method: "pane.resize",
            params: PaneResizeParams(
                pane: paneId,
                cols: cols,
                rows: rows,
                waitRedraw: waitRedraw ? true : nil
            )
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

    // MARK: - Artifacts

    public func artifactList(
        projectId: Int64,
        agent: String? = nil,
        sessionId: String? = nil,
        limit: Int? = 50
    ) async throws -> ArtifactListResult {
        try await call(
            method: "artifact.list",
            params: ArtifactListParams(project: projectId, agent: agent, sessionId: sessionId, limit: limit),
            timeoutSeconds: 15
        )
    }

    public func artifactGet(id: String) async throws -> ArtifactContentResult {
        try await call(
            method: "artifact.get",
            params: ArtifactIdParams(id: id),
            timeoutSeconds: 15
        )
    }

    public func artifactOpen(id: String) async throws -> ArtifactOpenResult {
        try await call(
            method: "artifact.open",
            params: ArtifactIdParams(id: id),
            timeoutSeconds: 10
        )
    }

    public func artifactClose(handleId: String) async throws -> ArtifactCloseResult {
        try await call(
            method: "artifact.close",
            params: ArtifactCloseParams(handleId: handleId),
            timeoutSeconds: 5
        )
    }

    // MARK: - Git

    public func gitChanges(projectId: Int64, limit: Int? = 1000) async throws -> GitChangesResult {
        try await call(
            method: "git.changes",
            params: GitChangesParams(project: projectId, limit: limit),
            timeoutSeconds: 20
        )
    }

    public func gitDiff(projectId: Int64, path: String, staged: Bool) async throws -> GitDiffResult {
        try await call(
            method: "git.diff",
            params: GitDiffParams(project: projectId, path: path, staged: staged),
            timeoutSeconds: 20
        )
    }

    public func gitLog(projectId: Int64, limit: Int = 50, offset: Int = 0) async throws -> GitLogResult {
        try await call(
            method: "git.log",
            params: GitLogParams(project: projectId, limit: limit, offset: offset),
            timeoutSeconds: 20
        )
    }

    public func gitCommitDiff(projectId: Int64, hash: String) async throws -> GitCommitDiffResult {
        try await call(
            method: "git.commitDiff",
            params: GitCommitDiffParams(project: projectId, hash: hash),
            timeoutSeconds: 20
        )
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
        params: Params,
        timeoutSeconds: Double = 15
    ) async throws -> ResultType {
        guard let socket else { throw KumuClientError.notConnected }
        let gen = connectionGeneration
        let id = nextId
        nextId += 1

        let envelope = RpcRequestEnvelope(id: id, method: method, params: params)
        let data = try encoder.encode(envelope)
        guard let text = String(data: data, encoding: .utf8) else {
            throw KumuClientError.missingResult
        }

        let timeoutTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(timeoutSeconds))
            guard !Task.isCancelled else { return }
            await self?.failPending(id: id, generation: gen, error: KumuClientError.timedOut)
        }
        defer { timeoutTask.cancel() }

        let rawResponse: Data = try await withCheckedThrowingContinuation { continuation in
            pending[id] = continuation
            Task {
                do {
                    try await socket.send(.string(text))
                } catch {
                    self.failPending(id: id, generation: gen, error: error)
                }
            }
        }

        let decoded = try decoder.decode(RpcResponseEnvelope<ResultType>.self, from: rawResponse)
        if let err = decoded.error {
            throw KumuClientError.rpc(err)
        }
        guard let result = decoded.result else {
            throw KumuClientError.missingResult
        }
        return result
    }

    private func failPending(id: UInt64, generation: UInt64, error: Error) {
        guard generation == connectionGeneration else { return }
        if let cont = pending.removeValue(forKey: id) {
            cont.resume(throwing: error)
        }
    }

    private func receiveLoop(_ ws: URLSessionWebSocketTask, generation: UInt64) async {
        while !Task.isCancelled, generation == connectionGeneration, self.socket === ws {
            do {
                let message = try await ws.receive()
                guard !Task.isCancelled, generation == connectionGeneration, self.socket === ws else {
                    break
                }
                handleIncomingMessage(message, generation: generation)
            } catch {
                if !Task.isCancelled {
                    handleReceiveError(error.localizedDescription, generation: generation, socket: ws)
                }
                break
            }
        }
    }

    func handleIncomingMessage(_ message: URLSessionWebSocketTask.Message, generation: UInt64) {
        guard generation == connectionGeneration else { return }
        switch message {
        case .string(let text):
            if let data = text.data(using: .utf8),
               let peek = try? self.decoder.decode(RpcIdPeek.self, from: data),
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
    }

    func handleReceiveError(_ message: String, generation: UInt64, socket ws: URLSessionWebSocketTask? = nil) {
        guard generation == connectionGeneration else { return }
        if let ws, self.socket !== ws {
            return
        }
        let waiting = pending
        pending.removeAll()
        for (_, cont) in waiting {
            cont.resume(throwing: KumuClientError.disconnected(message))
        }
        disconnectHandler?(message)
    }

    #if DEBUG
    /// Test helper: advances generation and returns the active generation so unit
    /// tests can verify stale receive/error callbacks are ignored without opening a socket.
    func beginTestConnectionGeneration() -> UInt64 {
        connectionGeneration &+= 1
        return connectionGeneration
    }
    #endif
}
