import Foundation

/// A single WebSocket/HTTP endpoint for reaching a Kumu desktop host (LAN or public).
public struct KumuEndpoint: Equatable, Sendable, Codable {
    public let scheme: String // "ws" or "wss"
    public let host: String
    public let port: Int?
    public let basePath: String

    public init(scheme: String, host: String, port: Int? = nil, basePath: String = "") {
        let lower = scheme.lowercased()
        self.scheme = (lower == "wss" || lower == "https") ? "wss" : "ws"
        self.host = host.trimmingCharacters(in: .whitespacesAndNewlines)
        self.port = port
        let trimmedPath = basePath.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        self.basePath = trimmedPath.isEmpty ? "" : "/\(trimmedPath)"
    }

    public var isSecure: Bool {
        scheme == "wss"
    }

    public var displayAddress: String {
        let formattedHost = host.contains(":") && !host.hasPrefix("[") ? "[\(host)]" : host
        if let port {
            return "\(formattedHost):\(port)\(basePath)"
        }
        return "\(formattedHost)\(basePath)"
    }

    public var webSocketURL: URL? {
        buildURL(scheme: scheme, trailingPath: "/")
    }

    public var httpBaseURL: URL? {
        buildURL(scheme: isSecure ? "https" : "http", trailingPath: "")
    }

    private func buildURL(scheme targetScheme: String, trailingPath: String) -> URL? {
        guard !host.isEmpty else { return nil }
        if let port, (port <= 0 || port > 65535) {
            return nil
        }
        var components = URLComponents()
        components.scheme = targetScheme
        components.host = host.trimmingCharacters(in: CharacterSet(charactersIn: "[]"))
        components.port = port
        components.path = basePath.isEmpty ? trailingPath : basePath + trailingPath
        return components.url
    }

    /// Parse a URL string (`https://`, `http://`, `wss://`, `ws://`, or bare `host[:port]`).
    public static func parseURL(_ raw: String, defaultSecure: Bool = true) -> KumuEndpoint? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !trimmed.contains(where: \.isWhitespace) else {
            return nil
        }
        let withScheme: String
        if trimmed.contains("://") {
            withScheme = trimmed
        } else {
            withScheme = "\(defaultSecure ? "https" : "http")://\(trimmed)"
        }
        guard let url = URL(string: withScheme),
              let components = URLComponents(url: url, resolvingAgainstBaseURL: false),
              let scheme = components.scheme?.lowercased(),
              ["ws", "wss", "http", "https"].contains(scheme),
              let host = components.host, !host.isEmpty else {
            return nil
        }
        if let port = components.port, (port <= 0 || port > 65535) {
            return nil
        }
        return KumuEndpoint(
            scheme: scheme,
            host: host,
            port: components.port,
            basePath: components.path
        )
    }
}

/// Parsed connection target from a desktop QR code (`kumu://connect?h=...&p=...&t=...&r=...&rt=...`)
/// or a direct `ws://` / `wss://` / `https://` link.
public struct ConnectLink: Equatable, Sendable {
    public let lanEndpoint: KumuEndpoint?
    public let lanToken: String?
    public let remoteEndpoint: KumuEndpoint?
    public let remoteToken: String?

    /// Convenience accessors kept for backward compatibility with single-endpoint callers/tests.
    public var host: String {
        lanEndpoint?.host ?? remoteEndpoint?.host ?? ""
    }

    public var port: Int {
        if let lan = lanEndpoint {
            return lan.port ?? (lan.isSecure ? 443 : 80)
        }
        if let remote = remoteEndpoint {
            return remote.port ?? (remote.isSecure ? 443 : 80)
        }
        return 9876
    }

    public var token: String {
        lanToken ?? remoteToken ?? ""
    }

    public init(host: String, port: Int, token: String) {
        self.lanEndpoint = KumuEndpoint(scheme: "ws", host: host, port: port)
        self.lanToken = token
        self.remoteEndpoint = nil
        self.remoteToken = nil
    }

    public init(
        lanEndpoint: KumuEndpoint?,
        lanToken: String?,
        remoteEndpoint: KumuEndpoint?,
        remoteToken: String?
    ) {
        self.lanEndpoint = lanEndpoint
        self.lanToken = lanToken
        self.remoteEndpoint = remoteEndpoint
        self.remoteToken = remoteToken
    }

    public static func parse(_ raw: String) -> ConnectLink? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URL(string: trimmed),
              let components = URLComponents(url: url, resolvingAgainstBaseURL: false) else {
            return nil
        }

        let queryItems = components.queryItems ?? []
        func query(_ name: String) -> String? {
            queryItems.first(where: { $0.name == name })?.value
        }

        let scheme = components.scheme?.lowercased()

        if scheme == "kumu" {
            var lanEp: KumuEndpoint?
            var lanTok: String?
            if let host = query("h"), !host.isEmpty,
               let portStr = query("p"), let port = Int(portStr), port > 0, port <= 65535,
               let token = query("t"), !token.isEmpty {
                lanEp = KumuEndpoint(scheme: "ws", host: host, port: port)
                lanTok = token
            }

            var remEp: KumuEndpoint?
            var remTok: String?
            if let remoteRaw = query("r"), !remoteRaw.isEmpty,
               let parsedRemote = KumuEndpoint.parseURL(remoteRaw, defaultSecure: true) {
                let candidateToken = query("rt") ?? query("t")
                if let candidateToken, !candidateToken.isEmpty {
                    remEp = parsedRemote
                    remTok = candidateToken
                }
            }

            guard lanEp != nil || remEp != nil else {
                return nil
            }
            return ConnectLink(
                lanEndpoint: lanEp,
                lanToken: lanTok,
                remoteEndpoint: remEp,
                remoteToken: remTok
            )
        }

        if let scheme, ["ws", "wss", "http", "https"].contains(scheme) {
            guard let endpoint = KumuEndpoint.parseURL(trimmed, defaultSecure: scheme == "wss" || scheme == "https"),
                  let token = query("token"), !token.isEmpty else {
                return nil
            }
            if endpoint.isSecure {
                return ConnectLink(
                    lanEndpoint: nil,
                    lanToken: nil,
                    remoteEndpoint: endpoint,
                    remoteToken: token
                )
            }
            return ConnectLink(
                lanEndpoint: endpoint,
                lanToken: token,
                remoteEndpoint: nil,
                remoteToken: nil
            )
        }

        return nil
    }
}
