import Foundation

/// Parsed connection target from a desktop QR code (`kumu://connect?h=...&p=...&t=...`)
/// or a direct `ws://host:port/?token=...` link.
public struct ConnectLink: Equatable, Sendable {
    public let host: String
    public let port: Int
    public let token: String

    public init(host: String, port: Int, token: String) {
        self.host = host
        self.port = port
        self.token = token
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

        if components.scheme?.lowercased() == "kumu" {
            guard let host = query("h"), !host.isEmpty,
                  let portStr = query("p"), let port = Int(portStr), port > 0, port <= 65535,
                  let token = query("t"), !token.isEmpty else {
                return nil
            }
            return ConnectLink(host: host, port: port, token: token)
        }

        if components.scheme?.lowercased() == "ws" || components.scheme?.lowercased() == "wss" {
            guard let host = components.host, !host.isEmpty,
                  let port = components.port, port > 0, port <= 65535,
                  let token = query("token"), !token.isEmpty else {
                return nil
            }
            return ConnectLink(host: host, port: port, token: token)
        }

        return nil
    }
}
