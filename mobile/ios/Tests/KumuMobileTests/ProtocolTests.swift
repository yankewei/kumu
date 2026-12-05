import XCTest
@testable import KumuMobile

final class ProtocolTests: XCTestCase {
    func testBinaryFrameRoundTrip() {
        let payload = Data("\u{1B}[32mhello\u{1B}[0m".utf8)
        let encoded = BinaryFrame(kind: .output, paneId: 42, payload: payload).encode()
        XCTAssertEqual(encoded.count, BinaryFrame.headerLength + payload.count)

        let decoded = BinaryFrame.decode(encoded)
        XCTAssertEqual(decoded?.kind, .output)
        XCTAssertEqual(decoded?.paneId, 42)
        XCTAssertEqual(decoded?.payload, payload)

        XCTAssertNil(BinaryFrame.decode(encoded.prefix(8)))
    }

    func testDecodePaneListAndInboxPrioritySorting() throws {
        let json = """
        {
          "panes": [
            {
              "id": 1, "project": 1, "projectName": "kumu", "title": "shell",
              "command": "zsh", "cwd": "/tmp", "focused": false, "selected": true,
              "state": "idle", "unread": false, "cols": 120, "rows": 38, "exited": false
            },
            {
              "id": 2, "project": 1, "projectName": "kumu", "title": "claude",
              "command": "claude", "cwd": "/tmp", "agent": "claude",
              "focused": true, "selected": true, "tabName": "mobile",
              "state": "waiting", "attention": "input", "unread": true,
              "cols": 120, "rows": 38, "exited": false
            },
            {
              "id": 3, "project": 1, "projectName": "kumu", "title": "codex",
              "command": "codex", "cwd": "/tmp", "agent": "codex",
              "focused": false, "selected": true, "tabName": "review",
              "state": "waiting", "attention": "permission", "unread": true,
              "cols": 120, "rows": 38, "exited": false
            },
            {
              "id": 4, "project": 1, "projectName": "kumu", "title": "build",
              "command": "claude", "cwd": "/tmp", "agent": "claude",
              "focused": false, "selected": true,
              "state": "running", "unread": false, "cols": 120, "rows": 38, "exited": false
            }
          ]
        }
        """
        let decoded = try JSONDecoder().decode(PaneListResult.self, from: Data(json.utf8))
        let sorted = PaneSummary.sortForInbox(decoded.panes)
        XCTAssertEqual(sorted.map(\.id), [3, 2, 4, 1])
        XCTAssertEqual(sorted[0].statusLabel, "Permission")
        XCTAssertEqual(sorted[1].statusLabel, "Needs Input")
    }

    func testParseConnectLinks() {
        let deep = ConnectLink.parse("kumu://connect?h=100.64.0.8&p=9876&t=abc123")
        XCTAssertEqual(deep, ConnectLink(host: "100.64.0.8", port: 9876, token: "abc123"))

        let ws = ConnectLink.parse("ws://127.0.0.1:9876/?token=dev")
        XCTAssertEqual(ws, ConnectLink(host: "127.0.0.1", port: 9876, token: "dev"))

        XCTAssertNil(ConnectLink.parse("kumu://connect?h=127.0.0.1&p=9876"))
        XCTAssertNil(ConnectLink.parse("https://example.com"))
    }
}
