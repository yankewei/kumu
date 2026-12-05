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
        XCTAssertEqual(sorted[0].statusLabel, "等待权限")
        XCTAssertEqual(sorted[1].statusLabel, "等待输入")
        XCTAssertTrue(sorted[0].needsAttention)
        XCTAssertFalse(sorted[2].needsAttention)
    }

    func testParseConnectLinks() {
        let deep = ConnectLink.parse("kumu://connect?h=100.64.0.8&p=9876&t=abc123")
        XCTAssertEqual(deep, ConnectLink(host: "100.64.0.8", port: 9876, token: "abc123"))

        let dual = ConnectLink.parse(
            "kumu://connect?h=192.168.1.10&p=9876&t=lan123&r=https%3A%2F%2Fkumu.example.com&rt=pub456"
        )
        XCTAssertEqual(dual?.lanEndpoint?.webSocketURL?.absoluteString, "ws://192.168.1.10:9876/")
        XCTAssertEqual(dual?.lanToken, "lan123")
        XCTAssertEqual(dual?.remoteEndpoint?.webSocketURL?.absoluteString, "wss://kumu.example.com/")
        XCTAssertEqual(dual?.remoteEndpoint?.httpBaseURL?.absoluteString, "https://kumu.example.com")
        XCTAssertEqual(dual?.remoteToken, "pub456")

        let wss = ConnectLink.parse("wss://kumu.example.com/?token=pub789")
        XCTAssertNil(wss?.lanEndpoint)
        XCTAssertEqual(wss?.remoteEndpoint?.webSocketURL?.absoluteString, "wss://kumu.example.com/")
        XCTAssertEqual(wss?.remoteToken, "pub789")

        let ws = ConnectLink.parse("ws://127.0.0.1:9876/?token=dev")
        XCTAssertEqual(ws, ConnectLink(host: "127.0.0.1", port: 9876, token: "dev"))

        XCTAssertNil(ConnectLink.parse("kumu://connect?h=127.0.0.1&p=9876"))
        XCTAssertNil(ConnectLink.parse("https://example.com"))
    }

    func testDecodeArtifactAndGitModels() throws {
        let artJson = """
        {
          "session": [{
            "version": 2, "id": "a1", "title": "Plan", "kind": "markdown", "entry": "index.md",
            "createdAt": "2026-12-05T10:00:00Z", "updatedAt": "2026-12-05T10:05:00Z",
            "tags": ["design"], "agent": "claude", "sessionId": "s1", "projectPath": "/tmp/kumu"
          }],
          "project": [],
          "sessionTotal": 1,
          "projectTotal": 0
        }
        """
        let art = try JSONDecoder().decode(ArtifactListResult.self, from: Data(artJson.utf8))
        XCTAssertEqual(art.totalCount, 1)
        XCTAssertEqual(art.session[0].kind, .markdown)

        let gitJson = """
        {
          "isRepo": true, "branch": "main",
          "staged": [{"path": "src/remote/mod.rs", "status": "M", "staged": true}],
          "unstaged": [{"path": "notes.md", "status": "?", "staged": false}],
          "totalStaged": 1, "totalUnstaged": 1, "truncated": false
        }
        """
        let changes = try JSONDecoder().decode(GitChangesResult.self, from: Data(gitJson.utf8))
        XCTAssertEqual(changes.totalCount, 2)
        XCTAssertEqual(changes.staged[0].fileName, "mod.rs")
        XCTAssertEqual(changes.staged[0].directoryPath, "src/remote/")
        XCTAssertEqual(changes.unstaged[0].directoryPath, "./")
    }

    func testUnifiedDiffParserHandlesEdgeCases() {
        let patch = """
        diff --git a/src/a.swift b/src/a.swift\r
        --- a/src/a.swift\r
        +++ b/src/a.swift\r
        @@ -1,2 +1,3 @@\r
         let x = 1\r
        -let y = 2\r
        ++++ not a file header\r
        +let z = 3\r
        \\ No newline at end of file\r
        diff --git "a/\\344\\270\\255\\346\\226\\207.png" "b/\\344\\270\\255\\346\\226\\207.png"\r
        Binary files /dev/null and "b/\\344\\270\\255\\346\\226\\207.png" differ\r
        """
        let files = UnifiedDiffParser.parse(patch)
        XCTAssertEqual(files.count, 2)
        XCTAssertEqual(files[0].path, "src/a.swift")
        XCTAssertEqual(files[0].hunks.count, 1)
        XCTAssertEqual(files[0].hunks[0].lines.count, 5)
        XCTAssertEqual(files[0].hunks[0].lines[2].kind, .add)
        XCTAssertEqual(files[0].hunks[0].lines[2].text, "+++ not a file header")
        XCTAssertEqual(files[0].hunks[0].lines[2].newLine, 2)
        XCTAssertEqual(files[0].hunks[0].lines[4].kind, .note)

        XCTAssertEqual(files[1].path, "中文.png")
        XCTAssertTrue(files[1].isBinary)
    }
}
