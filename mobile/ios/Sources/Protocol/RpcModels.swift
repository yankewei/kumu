import Foundation

public struct HostInfo: Codable, Sendable, Equatable {
    public let name: String
    public let version: String
    public let protocolVersion: UInt32
    public let pid: UInt32
    public let platform: String
}

public struct PaneSummary: Codable, Identifiable, Sendable, Equatable, Hashable {
    public let id: UInt64
    public let project: Int64
    public let projectName: String
    public let title: String
    public let command: String
    public let cwd: String
    public let agent: String?
    public let focused: Bool
    public let selected: Bool
    public let projectPath: String?
    public let agentSessionId: String?
    public let tabName: String?
    public let state: String
    public let attention: String?
    public let unread: Bool
    public let cols: UInt16
    public let rows: UInt16
    public let exited: Bool

    public var isAgent: Bool {
        agent != nil
    }

    public var displayTitle: String {
        let trimmed = title.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? command : trimmed
    }

    public var inboxPriority: Int {
        switch state {
        case "waiting":
            return attention == "permission" ? 0 : 1
        case "failed":
            return 2
        case "running":
            return 3
        case "completed":
            return 4
        default:
            return 5
        }
    }

    public var statusLabel: String {
        if exited { return "Exited" }
        switch state {
        case "waiting":
            if attention == "permission" { return "Permission" }
            if attention == "input" { return "Needs Input" }
            return "Needs You"
        case "failed":
            return "Failed"
        case "running":
            return "Working"
        case "completed":
            return "Done"
        default:
            return "Idle"
        }
    }

    public static func sortForInbox(_ panes: [PaneSummary]) -> [PaneSummary] {
        panes.sorted { lhs, rhs in
            if lhs.inboxPriority != rhs.inboxPriority {
                return lhs.inboxPriority < rhs.inboxPriority
            }
            if lhs.unread != rhs.unread {
                return lhs.unread && !rhs.unread
            }
            if lhs.projectName != rhs.projectName {
                return lhs.projectName.localizedCaseInsensitiveCompare(rhs.projectName) == .orderedAscending
            }
            return lhs.id < rhs.id
        }
    }
}

public struct PaneListResult: Codable, Sendable {
    public let panes: [PaneSummary]
}

public struct ProjectSummary: Codable, Identifiable, Sendable, Equatable, Hashable {
    public let id: Int64
    public let name: String
    public let path: String
    public let selected: Bool
}

public struct ProjectListResult: Codable, Sendable {
    public let projects: [ProjectSummary]
}

public struct AttachResult: Codable, Sendable {
    public let pane: PaneSummary
    public let cols: UInt16
    public let rows: UInt16
}

public struct ResizeResult: Codable, Sendable {
    public let pane: PaneSummary
    public let cols: UInt16
    public let rows: UInt16
}

public struct DetachResult: Codable, Sendable {
    public let detached: Bool
}

public struct SendResult: Codable, Sendable {
    public let pane: PaneSummary
    public let submitted: Bool
}

public struct RpcErrorPayload: Codable, Error, LocalizedError, Sendable {
    public let code: Int32
    public let message: String

    public var errorDescription: String? {
        message
    }
}

struct RpcRequestEnvelope<Params: Encodable>: Encodable {
    let jsonrpc = "2.0"
    let id: UInt64
    let method: String
    let params: Params
}

struct EmptyParams: Encodable {}

struct PaneIdParams: Encodable {
    let pane: UInt64
}

struct PaneSendParams: Encodable {
    let pane: UInt64
    let text: String
    let enter: Bool
}

struct PaneKeyParams: Encodable {
    let pane: UInt64
    let key: String
}

struct PaneResizeParams: Encodable {
    let pane: UInt64
    let cols: UInt16
    let rows: UInt16
}

struct PaneNewParams: Encodable {
    let project: Int64?
}

struct RpcResponseEnvelope<ResultType: Decodable>: Decodable {
    let jsonrpc: String
    let id: UInt64
    let result: ResultType?
    let error: RpcErrorPayload?
}

struct RpcIdPeek: Decodable {
    let id: UInt64
}
