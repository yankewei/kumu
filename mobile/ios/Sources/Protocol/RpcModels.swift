import Foundation

public struct HostInfo: Codable, Sendable, Equatable {
    public let name: String
    public let version: String
    public let protocolVersion: UInt32
    public let pid: UInt32
    public let platform: String
}

public struct PingResult: Codable, Sendable, Equatable {
    public let pong: Bool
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

    public var needsAttention: Bool {
        !exited && (state == "waiting" || state == "failed")
    }

    public var isWaiting: Bool {
        !exited && state == "waiting"
    }

    public var statusLabel: String {
        if exited { return "已退出" }
        switch state {
        case "waiting":
            if attention == "permission" { return "等待权限" }
            if attention == "input" { return "等待输入" }
            return "等待处理"
        case "failed":
            return "失败"
        case "running":
            return "运行中"
        case "completed":
            return "已完成"
        default:
            return "空闲"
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

public struct RemoveProjectResult: Codable, Sendable {
    public let project: Int64
    public let removedProjects: [Int64]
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

public struct CloseResult: Codable, Sendable {
    public let pane: UInt64
    public let closed: Bool
}

public struct SendResult: Codable, Sendable {
    public let pane: PaneSummary
    public let submitted: Bool
}

// MARK: - Artifacts

public enum ArtifactKind: String, Codable, Sendable, Equatable, Hashable {
    case markdown
    case html
    case text

    public var badgeLabel: String {
        switch self {
        case .markdown: return "MD"
        case .html: return "HTML"
        case .text: return "TXT"
        }
    }

    public var displayName: String {
        switch self {
        case .markdown: return "Markdown"
        case .html: return "HTML 原型"
        case .text: return "纯文本"
        }
    }
}

public struct ArtifactMeta: Codable, Identifiable, Sendable, Equatable, Hashable {
    public let version: UInt32?
    public let id: String
    public let title: String
    public let kind: ArtifactKind
    public let entry: String
    public let createdAt: String
    public let updatedAt: String
    public let source: String?
    public let tags: [String]
    public let agent: String
    public let sessionId: String
    public let projectPath: String
}

public struct ArtifactListResult: Codable, Sendable, Equatable {
    public let session: [ArtifactMeta]
    public let project: [ArtifactMeta]
    public let sessionTotal: Int
    public let projectTotal: Int

    public var totalCount: Int {
        sessionTotal + projectTotal
    }
}

public struct ArtifactContentResult: Codable, Sendable, Equatable {
    public let meta: ArtifactMeta
    public let content: String
    public let truncated: Bool
}

public struct ArtifactOpenResult: Codable, Sendable, Equatable {
    public let handleId: String
    public let port: UInt16?
    public let entryPath: String
    public let pathPrefix: String?
    public let cookieName: String
    public let cookieToken: String
    public let cookiePath: String?
    public let secure: Bool?
}

public struct ArtifactCloseResult: Codable, Sendable, Equatable {
    public let closed: Bool
}

// MARK: - Git

public struct GitChange: Codable, Identifiable, Sendable, Equatable, Hashable {
    public let path: String
    public let original: String?
    public let status: String
    public let staged: Bool

    public var id: String {
        "\(staged ? "S" : "U"):\(path)"
    }

    public var fileName: String {
        (path as NSString).lastPathComponent
    }

    public var directoryPath: String {
        let dir = (path as NSString).deletingLastPathComponent
        return dir.isEmpty ? "./" : dir + "/"
    }
}

public struct GitChangesResult: Codable, Sendable, Equatable {
    public let isRepo: Bool
    public let branch: String
    public let staged: [GitChange]
    public let unstaged: [GitChange]
    public let totalStaged: Int
    public let totalUnstaged: Int
    public let truncated: Bool

    public var totalCount: Int {
        totalStaged + totalUnstaged
    }
}

public struct GitDiffResult: Codable, Sendable, Equatable {
    public let path: String
    public let patch: String
    public let truncated: Bool
}

public struct GitCommit: Codable, Identifiable, Sendable, Equatable, Hashable {
    public let hash: String
    public let short: String
    public let refs: [String]
    public let author: String
    public let date: String
    public let subject: String
    public let parents: Int

    public var id: String { hash }
}

public struct GitLogResult: Codable, Sendable, Equatable {
    public let isRepo: Bool
    public let branch: String
    public let commits: [GitCommit]
    public let hasMore: Bool
}

public struct GitCommitDiffResult: Codable, Sendable, Equatable {
    public let hash: String
    public let patch: String
    public let truncated: Bool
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

/// Optional viewport so the desktop resizes before snapshotting; nil lets the
/// server keep its current size.
struct PaneAttachParams: Encodable {
    let pane: UInt64
    let cols: Int?
    let rows: Int?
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
    let waitRedraw: Bool?
}

struct PaneNewParams: Encodable {
    let project: Int64?
}

struct ProjectIdParams: Encodable {
    let project: Int64
}

struct ArtifactListParams: Encodable {
    let project: Int64
    let agent: String?
    let sessionId: String?
    let limit: Int?
}

struct ArtifactIdParams: Encodable {
    let id: String
}

struct ArtifactCloseParams: Encodable {
    let handleId: String
}

struct GitChangesParams: Encodable {
    let project: Int64
    let limit: Int?
}

struct GitDiffParams: Encodable {
    let project: Int64
    let path: String
    let staged: Bool
}

struct GitLogParams: Encodable {
    let project: Int64
    let limit: Int
    let offset: Int
}

struct GitCommitDiffParams: Encodable {
    let project: Int64
    let hash: String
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
