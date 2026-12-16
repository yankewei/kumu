import SwiftTerm
import UIKit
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

    func testDecodeProjectRemoveAndPaneCloseResults() throws {
        let removed = try JSONDecoder().decode(
            RemoveProjectResult.self,
            from: Data(#"{"project":3,"removedProjects":[3,4]}"#.utf8)
        )
        XCTAssertEqual(removed.project, 3)
        XCTAssertEqual(removed.removedProjects, [3, 4])

        let closed = try JSONDecoder().decode(
            CloseResult.self,
            from: Data(#"{"pane":9,"closed":true}"#.utf8)
        )
        XCTAssertEqual(closed.pane, 9)
        XCTAssertTrue(closed.closed)
    }

    func testParseConnectLinks() {
        let deep = ConnectLink.parse("kumu://connect?h=100.64.0.8&p=9876&t=abc123")
        XCTAssertEqual(deep?.lanEndpoint, KumuEndpoint(scheme: "ws", host: "100.64.0.8", port: 9876))
        XCTAssertEqual(deep?.lanToken, "abc123")
        XCTAssertNil(deep?.remoteEndpoint)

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
        XCTAssertEqual(ws?.lanEndpoint, KumuEndpoint(scheme: "ws", host: "127.0.0.1", port: 9876))
        XCTAssertEqual(ws?.lanToken, "dev")

        let missingRemoteToken = ConnectLink.parse(
            "kumu://connect?h=192.168.1.10&p=9876&t=lan123&r=https%3A%2F%2Fkumu.example.com"
        )
        XCTAssertEqual(missingRemoteToken?.lanToken, "lan123")
        XCTAssertNil(missingRemoteToken?.remoteEndpoint)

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

    @MainActor
    func testKumuTerminalViewSuppressesQueryRepliesAndKeepsAltScreenStable() async throws {
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 393, height: 852))
        let vc = UIViewController()
        window.rootViewController = vc
        window.makeKeyAndVisible()

        let tv = KumuTerminalView(frame: CGRect(x: 0, y: 0, width: 393, height: 560))
        let spy = SpyTerminalDelegate()
        tv.terminalDelegate = spy
        tv.font = UIFont.monospacedSystemFont(ofSize: 12, weight: .regular)
        tv.contentInsetAdjustmentBehavior = .never
        vc.view.addSubview(tv)
        window.layoutIfNeeded()

        let dims = tv.terminalDimensions
        // Simulate Kumu's alt-screen Snapshot::to_ansi() followed by OpenCode's
        // post-SIGWINCH queries (`CSI 14 t` + `CSI c`).
        var seq = "\u{1B}[?2026l\u{1B}[?1049h\u{1B}[r\u{1B}[?6l\u{1B}[?25l\u{1B}[0m\u{1B}[2J\u{1B}[?7l"
        for row in 1...dims.rows {
            seq += "\u{1B}[0m\u{1B}[\(row);1H\u{1B}[48;2;8;8;8m" + String(repeating: " ", count: dims.cols)
        }
        seq += "\u{1B}[0m\u{1B}[?7h\u{1B}[1;1H\u{1B}[14t\u{1B}[c"

        let bytes = [UInt8](seq.utf8)
        tv.feed(byteArray: bytes[...])
        try await Task.sleep(for: .milliseconds(150))

        XCTAssertTrue(spy.sent.isEmpty, "Automatic VT query replies must not be forwarded to PTY")

        // Simulate keyboard shrinking and restoring viewport height.
        tv.frame = CGRect(x: 0, y: 0, width: 393, height: 280)
        tv.layoutIfNeeded()
        try await Task.sleep(for: .milliseconds(100))
        let shrunk = tv.terminalStateSnapshot()
        XCTAssertEqual(shrunk.viewportRow, 0, "Alt screen must not scroll into primary scrollback")
        XCTAssertEqual(tv.contentOffset.y, 0, accuracy: 0.5)
    }

    func testMouseReportSequenceFilter() {
        let allowed = [
            "\u{1B}[<64;12;8M",     // SGR wheel up
            "\u{1B}[<65;12;8M",     // SGR wheel down
            "\u{1B}[<0;5;3m",       // SGR button release
            "\u{1B}[<35;1200;900M", // SGR-Pixels (mode 1016)
            "\u{1B}[M !!",          // X10 mouse report
            "\u{1B}[32;10;5M",      // URxvt mouse report
        ]
        for seq in allowed {
            let bytes = [UInt8](seq.utf8)
            XCTAssertTrue(KumuTerminalView.isMouseReportSequence(bytes[...]), "Expected mouse packet to pass: \(seq)")
        }

        // Mode 1005 encodes a coordinate past column 94 as a UTF-8 sequence, so
        // the packet grows past four bytes. SwiftTerm's `.utf8` protocol emits
        // exactly this shape, which is why the X10 branch cannot assume one
        // byte per coordinate.
        let utf8X10: [UInt8] = [0x1B, 0x5B, 0x4D, 0x20, 0xC3, 0xA9, 0x21]
        XCTAssertTrue(
            KumuTerminalView.isMouseReportSequence(utf8X10[...]),
            "Expected a UTF-8 encoded X10 packet to pass"
        )

        let blocked = [
            "\u{1B}[?62;4c",      // DA1 query reply
            "\u{1B}[4;560;393t",  // CSI 14t reply
            "\u{1B}[1;1R",        // CPR reply
            "\u{1B}[I",           // Focus in
            "\u{1B}[?997;1n",     // Color scheme report
            "\u{1B}[48;24;80t",   // In-band resize report
            "\u{1B}]10;rgb:ffff/ffff/ffff\u{1B}\\", // OSC 10 color reply
            "\u{1B}[A",           // Arrow up
            "\u{1B}[M",           // Truncated X10 packet
            // SwiftTerm calls `sendResponse` once per event. A batch is rejected
            // rather than half-forwarded, so a future batching dependency fails
            // here instead of silently dropping clicks in the field.
            "\u{1B}[<0;5;3M\u{1B}[<0;5;3m",
        ]
        for seq in blocked {
            let bytes = [UInt8](seq.utf8)
            XCTAssertFalse(KumuTerminalView.isMouseReportSequence(bytes[...]), "Expected non-mouse reply to be blocked: \(seq)")
        }
    }

    @MainActor
    func testKumuTerminalViewMirrorsInputModesForwardsMouseAndResetsOnReattach() async throws {
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 393, height: 852))
        let vc = UIViewController()
        window.rootViewController = vc
        window.makeKeyAndVisible()

        let controller = TerminalController()
        let tv = KumuTerminalView(frame: CGRect(x: 0, y: 0, width: 393, height: 560))
        let spy = SpyTerminalDelegate()
        tv.terminalDelegate = spy
        tv.font = UIFont.monospacedSystemFont(ofSize: 12, weight: .regular)
        tv.contentInsetAdjustmentBehavior = .never
        vc.view.addSubview(tv)
        window.layoutIfNeeded()
        controller.attach(view: tv)

        // An OpenCode-like attach snapshot: alt screen, button-event mouse
        // tracking, application cursor keys and bracketed paste, plus VT queries
        // whose automatic replies must stay suppressed.
        let attachSeq = "\u{1B}[?1049h\u{1B}[2J\u{1B}[1;1HOpenCode"
            + "\u{1B}[?1002h\u{1B}[?1006h\u{1B}[?1h\u{1B}[?2004h"
            + "\u{1B}[14t\u{1B}[c\u{1B}[6n\u{1B}[?996n"
        controller.receive(Data(attachSeq.utf8))

        // Watch the terminal's own input state instead of sleeping a fixed
        // time: it only changes once the feed queue has parsed the snapshot.
        let mirrored = await waitUntil {
            guard let modes = tv.terminalInputStateSnapshot() else { return false }
            return modes.mouseMode == Terminal.MouseMode.buttonEventTracking
                && modes.bracketedPasteMode
        }
        XCTAssertTrue(mirrored, "Attach snapshot never applied mouse tracking and bracketed paste")
        XCTAssertEqual(tv.terminalInputStateSnapshot()?.applicationCursor, true)
        XCTAssertTrue(
            spy.leakedReplies.isEmpty,
            "Automatic VT query replies must never reach the PTY: \(spy.describe())"
        )

        // A tap on a mouse-tracking TUI must reach the program as SGR.
        spy.clear()
        XCTAssertTrue(tv.forwardTap(at: CGPoint(x: 40, y: 40)))
        let forwarded = await waitUntil { !spy.sent.isEmpty }
        XCTAssertTrue(forwarded, "Expected an SGR mouse report")
        let joined = spy.sent.compactMap { String(data: $0, encoding: .utf8) }.joined()
        XCTAssertTrue(joined.contains("\u{1B}[<0;"), "Expected SGR mouse report, got: \(joined)")
        XCTAssertTrue(
            spy.leakedReplies.isEmpty,
            "Only mouse reports may be forwarded: \(spy.describe())"
        )

        // Switching to a plain primary-screen pane must clear every mode and
        // let taps fall back to local selection instead of forwarding packets.
        spy.clear()
        controller.resetForReattach()
        controller.receive(Data("\u{1B}[?1049l\u{1B}[2J\u{1B}[1;1H$ ".utf8))

        let cleared = await waitUntil {
            guard let modes = tv.terminalInputStateSnapshot() else { return false }
            return modes.mouseMode == Terminal.MouseMode.off
                && !modes.bracketedPasteMode
                && !modes.applicationCursor
        }
        XCTAssertTrue(cleared, "Input modes must not leak across a pane reattach")
        XCTAssertFalse(
            tv.forwardTap(at: CGPoint(x: 40, y: 40)),
            "Mouse tracking must not leak across pane reattach"
        )
        XCTAssertTrue(spy.sent.isEmpty, "A cleared pane must forward nothing, got: \(spy.describe())")
    }

    func testTerminalKeyboardStateTransitionsAndFocusGate() {
        var state = TerminalKeyboardState()
        XCTAssertEqual(state.panelMode, .idle)
        XCTAssertFalse(state.showsDismissButton)
        XCTAssertEqual(state.decideTerminalFocusRequest(isProgrammatic: false), .allow)

        // Compose focus + soft keyboard visibility
        state.setComposeFocused(true)
        XCTAssertEqual(state.panelMode, .compose)
        XCTAssertEqual(state.decideTerminalFocusRequest(isProgrammatic: false), .dismissCompose)
        XCTAssertEqual(state.decideTerminalFocusRequest(isProgrammatic: true), .allow)

        // Zero-height notification (e.g. hardware keyboard without shortcut bar) must not show dismiss.
        state.applyKeyboardWillShow(frameHeight: 0)
        XCTAssertFalse(state.showsDismissButton)
        state.applyKeyboardWillShow(frameHeight: 300)
        XCTAssertTrue(state.showsDismissButton)

        // Switching compose -> terminal must survive a late compose-blur callback.
        state.setTerminalFocused(true)
        state.setComposeFocused(false)
        XCTAssertEqual(state.focus, .terminal)
        XCTAssertEqual(state.panelMode, .terminalDirect)

        // Switching terminal -> compose must survive a late terminal-resign callback.
        state.setComposeFocused(true)
        state.setTerminalFocused(false)
        XCTAssertEqual(state.focus, .compose)

        // Floating iPad keyboard stays dismissible but must not trigger a
        // grid-expansion settle wait since it does not shrink the viewport.
        let iPadWindow = CGRect(x: 0, y: 0, width: 1024, height: 768)
        let dockedFrame = CGRect(x: 0, y: 468, width: 1024, height: 300)
        let floatingFrame = CGRect(x: 340, y: 380, width: 320, height: 260)
        XCTAssertTrue(TerminalKeyboardState.keyboardFrameAffectsLayout(dockedFrame, in: iPadWindow))
        XCTAssertFalse(TerminalKeyboardState.keyboardFrameAffectsLayout(floatingFrame, in: iPadWindow))
        state.applyKeyboardWillShow(frameHeight: floatingFrame.height, affectsLayout: false)
        XCTAssertTrue(state.showsDismissButton)
        XCTAssertFalse(state.shouldWaitForGridExpansionOnDismiss)
        state.applyKeyboardWillShow(frameHeight: dockedFrame.height, affectsLayout: true)
        XCTAssertTrue(state.shouldWaitForGridExpansionOnDismiss)

        // External keyboard hide clears dismiss button and advances hide generation on didHide.
        let genBefore = state.keyboardHideGeneration
        state.applyKeyboardWillHide()
        XCTAssertFalse(state.showsDismissButton)
        XCTAssertTrue(state.isKeyboardHiding)
        state.applyKeyboardDidHide()
        XCTAssertFalse(state.isKeyboardHiding)
        XCTAssertEqual(state.keyboardHideGeneration, genBefore &+ 1)
        state.clearFocus()
        XCTAssertEqual(state.panelMode, .idle)

        // Slash commands open interactive TUI panels (e.g. agy `/usage`) and
        // should dismiss the compose keyboard to expose navigation/Esc keys.
        XCTAssertTrue(TerminalKeyboardState.shouldDismissKeyboardAfterSend("/usage"))
        XCTAssertTrue(TerminalKeyboardState.shouldDismissKeyboardAfterSend("  /model "))
        XCTAssertFalse(TerminalKeyboardState.shouldDismissKeyboardAfterSend("continue"))
        XCTAssertFalse(TerminalKeyboardState.shouldDismissKeyboardAfterSend(""))
    }

    @MainActor
    func testSettleGridAfterKeyboardDismissWaitsForExpandedFinalSize() async {
        // Intermediate row count repeating across multiple frames during keyboard
        // dismiss animation must not settle early until `keyboardDidHide` fires.
        let animatedFrames: [(grid: (cols: Int, rows: Int), phase: KeyboardDismissPhase)] = [
            ((46, 15), .animating),
            ((46, 22), .animating),
            ((46, 22), .animating),
            ((46, 22), .animating),
            ((46, 22), .animating),
            ((46, 28), .finished),
            ((46, 28), .finished),
            ((46, 28), .finished),
        ]
        var animIdx = 0
        let animatedSettled = await TerminalKeyboardState.settleGridAfterKeyboardDismiss(
            previousGrid: (46, 15),
            pollInterval: .zero,
            dismissPhase: { @MainActor in
                animatedFrames[min(max(animIdx - 1, 0), animatedFrames.count - 1)].phase
            }
        ) { @MainActor in
            let current = animatedFrames[min(animIdx, animatedFrames.count - 1)].grid
            animIdx += 1
            return current
        }
        XCTAssertEqual(animatedSettled?.cols, 46)
        XCTAssertEqual(animatedSettled?.rows, 28)

        // Pure polling fallback (without dismissPhase) also survives repeated
        // intermediate frames (3 frames < default requiredStableTicks = 5).
        let fallbackFrames: [(cols: Int, rows: Int)] = [
            (46, 15), (46, 22), (46, 22), (46, 22),
            (46, 28), (46, 28), (46, 28), (46, 28), (46, 28), (46, 28),
        ]
        var fallbackIdx = 0
        let fallbackSettled = await TerminalKeyboardState.settleGridAfterKeyboardDismiss(
            previousGrid: (46, 15),
            pollInterval: .zero
        ) { @MainActor in
            let current = fallbackFrames[min(fallbackIdx, fallbackFrames.count - 1)]
            fallbackIdx += 1
            return current
        }
        XCTAssertEqual(fallbackSettled?.cols, 46)
        XCTAssertEqual(fallbackSettled?.rows, 28)

        // When no docked soft keyboard was visible (`previousGrid == nil`), return immediately.
        var immediateCalls = 0
        let immediate = await TerminalKeyboardState.settleGridAfterKeyboardDismiss(
            previousGrid: nil,
            pollInterval: .zero
        ) { @MainActor in
            immediateCalls += 1
            return (46, 28)
        }
        XCTAssertEqual(immediateCalls, 1)
        XCTAssertEqual(immediate?.rows, 28)

        // Unchanged grid exits promptly once `keyboardDidHide` arrives instead
        // of burning the full 22-tick change timeout (~352ms).
        var didHideUnchangedCalls = 0
        let didHideUnchanged = await TerminalKeyboardState.settleGridAfterKeyboardDismiss(
            previousGrid: (46, 28),
            pollInterval: .zero,
            maxWaitForChangeTicks: 22,
            postHideStableTicks: 2,
            dismissPhase: { .finished }
        ) { @MainActor in
            didHideUnchangedCalls += 1
            return (46, 28)
        }
        XCTAssertEqual(didHideUnchangedCalls, 3)
        XCTAssertEqual(didHideUnchanged?.rows, 28)

        // If no hide notification arrives at all and grid never changes, exit at
        // the shorter `maxWaitPendingTicks` cap instead of waiting all 22 ticks.
        var pendingUnchangedCalls = 0
        let pendingUnchanged = await TerminalKeyboardState.settleGridAfterKeyboardDismiss(
            previousGrid: (46, 28),
            pollInterval: .zero,
            maxWaitForChangeTicks: 22,
            maxWaitPendingTicks: 6,
            dismissPhase: { .pending }
        ) { @MainActor in
            pendingUnchangedCalls += 1
            return (46, 28)
        }
        XCTAssertEqual(pendingUnchangedCalls, 7)
        XCTAssertEqual(pendingUnchanged?.rows, 28)
    }

    @MainActor
    func testKumuTerminalViewFocusGateAndResponderCallbacks() {
        // Unattached view fails becomeFirstResponder and must not emit a false-positive focus event.
        let detached = KumuTerminalView(frame: CGRect(x: 0, y: 0, width: 300, height: 400))
        var detachedEvents: [Bool] = []
        detached.onFirstResponderChanged = { detachedEvents.append($0) }
        XCTAssertFalse(detached.becomeFirstResponder())
        XCTAssertTrue(detachedEvents.isEmpty)

        // Attached view enforces the non-programmatic gate and notifies on real responder transitions.
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 393, height: 852))
        let vc = UIViewController()
        window.rootViewController = vc
        window.makeKeyAndVisible()

        let controller = TerminalController()
        let tv = KumuTerminalView(frame: CGRect(x: 0, y: 0, width: 393, height: 560))
        vc.view.addSubview(tv)
        window.layoutIfNeeded()
        controller.attach(view: tv)

        var state = TerminalKeyboardState(focus: .compose, isSoftKeyboardVisible: true)
        var gateCalls: [Bool] = []
        var focusEvents: [Bool] = []
        tv.onWillBecomeFirstResponder = { isProgrammatic in
            gateCalls.append(isProgrammatic)
            return state.decideTerminalFocusRequest(isProgrammatic: isProgrammatic) == .allow
        }
        tv.onFirstResponderChanged = { isFocused in
            focusEvents.append(isFocused)
            state.setTerminalFocused(isFocused)
        }

        // Plain-shell tap while compose is active must be rejected.
        XCTAssertFalse(tv.becomeFirstResponder())
        XCTAssertFalse(tv.isFirstResponder)
        XCTAssertEqual(gateCalls, [false])
        XCTAssertTrue(focusEvents.isEmpty)

        // Explicit programmatic switch bypasses the gate and becomes first responder.
        XCTAssertTrue(controller.focusKeyboardProgrammatically())
        XCTAssertTrue(tv.isFirstResponder)
        XCTAssertEqual(gateCalls, [false, true])
        XCTAssertEqual(focusEvents, [true])
        XCTAssertEqual(state.focus, .terminal)

        // Dismiss resigns first responder and clears terminal focus.
        controller.dismissKeyboard()
        XCTAssertFalse(tv.isFirstResponder)
        XCTAssertEqual(focusEvents, [true, false])
        XCTAssertEqual(state.focus, .none)
    }

    @MainActor
    func testKumuTerminalViewPreservesPrimaryScrollbackFromAttachSnapshot() async {
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 393, height: 852))
        let vc = UIViewController()
        window.rootViewController = vc
        window.makeKeyAndVisible()

        let controller = TerminalController()
        let tv = KumuTerminalView(
            frame: CGRect(x: 0, y: 0, width: 393, height: 420),
            font: UIFont.monospacedSystemFont(ofSize: 12, weight: .regular),
            options: TerminalOptions(scrollback: SwiftTermView.scrollbackLines)
        )
        tv.contentInsetAdjustmentBehavior = .never
        vc.view.addSubview(tv)
        window.layoutIfNeeded()
        controller.attach(view: tv)

        let dims = tv.terminalDimensions
        let totalLines = dims.rows + 60
        var payload = "\u{1B}[?2026l\u{1B}[?1049l\u{1B}[r\u{1B}[?6l\u{1B}[?25l\u{1B}[0m\u{1B}[3J\u{1B}[2J\u{1B}[H\u{1B}[?7l"
        for i in 1...totalLines {
            payload += String(format: "agent-line-%03d", i)
            if i < totalLines {
                payload += "\r\n"
            }
        }
        payload += "\u{1B}[0m\u{1B}[?7h\u{1B}[\(dims.rows);15H\u{1B}[?25h"

        controller.resetForReattach()
        controller.receive(Data(payload.utf8))

        let synced = await waitUntil {
            tv.terminalStateSnapshot().viewportRow >= 55
        }
        XCTAssertTrue(synced, "Primary attach snapshot must populate SwiftTerm scrollback")

        let bottomRows = tv.visibleRowsText(0..<dims.rows)
        XCTAssertTrue(
            bottomRows.contains(where: { $0.contains(String(format: "agent-line-%03d", totalLines)) }),
            "Latest active line must be visible at the bottom: \(bottomRows)"
        )

        // Scrolling to the top of scrollback must reveal the very first agent line.
        tv.scrollTo(row: 0)
        let topRows = tv.visibleRowsText(0..<dims.rows)
        XCTAssertTrue(
            topRows.first?.contains("agent-line-001") == true,
            "Earliest scrollback line must be visible at row 0: \(topRows)"
        )

        // Sending keys/commands from the toolbar must snap back from scrollback
        // history to the live bottom viewport and resume auto-follow.
        controller.scrollToBottom()
        XCTAssertGreaterThanOrEqual(tv.terminalStateSnapshot().viewportRow, 55)
        controller.receive(Data("\r\nagent-live-tail".utf8))
        let followed = await waitUntil {
            tv.visibleRowsText(0..<dims.rows).contains(where: { $0.contains("agent-live-tail") })
        }
        XCTAssertTrue(followed, "Terminal must keep following live output after scrollToBottom()")
    }

    @MainActor
    func testTerminalControllerWaitsForLayoutAndCommitsSnapshotCallback() async {
        let controller = TerminalController()
        let tv = KumuTerminalView(
            frame: .zero,
            font: UIFont.monospacedSystemFont(ofSize: 12, weight: .regular),
            options: TerminalOptions(scrollback: SwiftTermView.scrollbackLines)
        )
        controller.attach(view: tv)

        // Setting a non-zero frame before `layoutSubviews()` must not leak SwiftTerm's
        // default 80x25 dimensions into the first `pane.attach`.
        tv.frame = CGRect(x: 0, y: 0, width: 393, height: 500)
        XCTAssertNil(controller.currentGridSize())

        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 393, height: 852))
        let vc = UIViewController()
        window.rootViewController = vc
        window.makeKeyAndVisible()
        vc.view.addSubview(tv)
        window.layoutIfNeeded()

        let laidOut = controller.currentGridSize()
        XCTAssertNotNil(laidOut)
        XCTAssertNotEqual(laidOut?.cols, 80, "Expected mobile viewport cols after layout, not default 80")

        // Snapshot commit callback must fire after bytes are parsed, and also for empty snapshots.
        var committed = false
        controller.receive(Data("\u{1B}[2J\u{1B}[HSNAP_READY".utf8)) {
            Task { @MainActor in
                committed = true
            }
        }
        let didCommit = await waitUntil { committed }
        XCTAssertTrue(didCommit)
        let rows = tv.visibleRowsText(0..<3)
        XCTAssertTrue(rows.contains(where: { $0.contains("SNAP_READY") }), "Expected snapshot text before reveal: \(rows)")

        var emptyCommitted = false
        controller.receive(Data()) {
            Task { @MainActor in
                emptyCommitted = true
            }
        }
        let didEmptyCommit = await waitUntil { emptyCommitted }
        XCTAssertTrue(didEmptyCommit, "Empty snapshot must still fire commit callback so the cover cannot stick")
    }

    func testForegroundResumeStateTransitions() {
        var state = ForegroundResumeState()

        // Pulling notification/control center (.inactive -> .active) while connected must not probe or reconnect.
        state.handleSceneInactive()
        XCTAssertFalse(state.isForeground)
        XCTAssertEqual(
            state.handleSceneActive(isInWorkspace: true, isConnected: true, isConnecting: false),
            .none
        )

        // Background keep-alive is only requested when actively viewing a connected terminal.
        XCTAssertFalse(
            state.handleSceneBackground(isInWorkspace: true, isTerminalActive: false, isConnected: true)
        )
        XCTAssertEqual(
            state.handleSceneActive(isInWorkspace: true, isConnected: true, isConnecting: false),
            .probeThenReconnectIfDead
        )

        XCTAssertTrue(
            state.handleSceneBackground(isInWorkspace: true, isTerminalActive: true, isConnected: true)
        )
        // Disconnect while backgrounded must defer reconnect until foreground return.
        XCTAssertFalse(state.handleDisconnect())
        XCTAssertEqual(
            state.handleSceneActive(isInWorkspace: true, isConnected: false, isConnecting: true),
            .reconnectImmediately(cancelInFlight: true, silent: true)
        )

        // Background grace expiration marks recovery needed for immediate silent reconnect on resume.
        _ = state.handleSceneBackground(isInWorkspace: true, isTerminalActive: true, isConnected: true)
        state.handleBackgroundGraceExpired()
        XCTAssertEqual(
            state.handleSceneActive(isInWorkspace: true, isConnected: false, isConnecting: false),
            .reconnectImmediately(cancelInFlight: false, silent: true)
        )

        // Foreground disconnect schedules normal foreground auto-reconnect.
        XCTAssertTrue(state.handleDisconnect())
    }

    func testOrderedCandidatesTightensLanTimeoutWithRemoteFallback() {
        let lan = KumuEndpoint(scheme: "ws", host: "192.168.1.20", port: 9876)
        let remote = KumuEndpoint(scheme: "wss", host: "relay.kumu.one", port: nil, basePath: "/d/dev")

        let wifiDual = AppState.orderedCandidates(
            lan: (lan, "lan-tok"),
            remote: (remote, "rem-tok"),
            isCellularNetwork: false
        )
        XCTAssertEqual(wifiDual.map(\.0), [.lan, .remote])
        XCTAssertEqual(wifiDual[0].3, 1.0, accuracy: 0.001)

        let wifiLanOnly = AppState.orderedCandidates(
            lan: (lan, "lan-tok"),
            remote: nil,
            isCellularNetwork: false
        )
        XCTAssertEqual(wifiLanOnly[0].3, 6.0, accuracy: 0.001)
    }

    @MainActor
    func testTerminalAttachGateAndAtomicSnapshotReplacement() async {
        XCTAssertEqual(
            TerminalAttachGate.attachMode(for: 1, committedPaneId: nil, hasLaidOutGrid: true),
            .initial
        )
        XCTAssertEqual(
            TerminalAttachGate.attachMode(for: 2, committedPaneId: 1, hasLaidOutGrid: true),
            .initial
        )
        XCTAssertEqual(
            TerminalAttachGate.attachMode(for: 1, committedPaneId: 1, hasLaidOutGrid: false),
            .initial
        )
        XCTAssertEqual(
            TerminalAttachGate.attachMode(for: 1, committedPaneId: 1, hasLaidOutGrid: true),
            .seamless
        )

        let gate = TerminalAttachGate()
        let snapA = Data("\u{1B}[2J\u{1B}[HFRAME_A".utf8)
        let snapB = Data("\u{1B}[2J\u{1B}[HFRAME_B".utf8)

        // Initial attach gates early output until snapshot arrives.
        gate.begin(attempt: 1, mode: .initial, allowIdenticalSkip: false)
        XCTAssertEqual(
            gate.accept(BinaryFrame(kind: .output, paneId: 1, payload: Data("early".utf8)), attempt: 1),
            .ignore
        )
        XCTAssertEqual(
            gate.accept(BinaryFrame(kind: .snapshot, paneId: 1, payload: snapA), attempt: 1),
            .applyInitialSnapshot(snapA)
        )

        // Seamless reconnect with identical snapshot and no intervening output skips re-feed.
        gate.begin(attempt: 2, mode: .seamless, allowIdenticalSkip: true)
        XCTAssertEqual(
            gate.accept(BinaryFrame(kind: .output, paneId: 1, payload: Data("stale".utf8)), attempt: 1),
            .ignore
        )
        XCTAssertEqual(
            gate.accept(BinaryFrame(kind: .output, paneId: 1, payload: Data("pre-snap".utf8)), attempt: 2),
            .ignore
        )
        XCTAssertEqual(
            gate.accept(BinaryFrame(kind: .snapshot, paneId: 1, payload: snapA), attempt: 2),
            .skipIdenticalSnapshot
        )

        // Intervening live output invalidates the clean snapshot fast path.
        XCTAssertEqual(
            gate.accept(BinaryFrame(kind: .output, paneId: 1, payload: Data("delta".utf8)), attempt: 2),
            .appendOutput(Data("delta".utf8))
        )
        gate.begin(attempt: 3, mode: .seamless, allowIdenticalSkip: true)
        XCTAssertEqual(
            gate.accept(BinaryFrame(kind: .snapshot, paneId: 1, payload: snapA), attempt: 3),
            .replaceSnapshotAtomically(snapA)
        )

        // Manual resync (`allowIdenticalSkip: false`) always atomically replaces even for identical bytes.
        gate.begin(attempt: 4, mode: .seamless, allowIdenticalSkip: false)
        XCTAssertEqual(
            gate.accept(BinaryFrame(kind: .snapshot, paneId: 1, payload: snapA), attempt: 4),
            .replaceSnapshotAtomically(snapA)
        )

        // Fallback opens output gate if a snapshot is missing.
        gate.begin(attempt: 5, mode: .seamless, allowIdenticalSkip: true)
        gate.openOutputIfStillAwaiting(attempt: 5)
        XCTAssertEqual(
            gate.accept(BinaryFrame(kind: .output, paneId: 1, payload: Data("after-fallback".utf8)), attempt: 5),
            .appendOutput(Data("after-fallback".utf8))
        )

        // Verify `TerminalController.replaceWithSnapshot` atomically replaces displayed screen content.
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 393, height: 852))
        let vc = UIViewController()
        window.rootViewController = vc
        window.makeKeyAndVisible()

        let tv = KumuTerminalView(
            frame: CGRect(x: 0, y: 0, width: 393, height: 500),
            font: UIFont.monospacedSystemFont(ofSize: 12, weight: .regular),
            options: TerminalOptions(scrollback: SwiftTermView.scrollbackLines)
        )
        vc.view.addSubview(tv)
        window.layoutIfNeeded()

        let controller = TerminalController()
        controller.attach(view: tv)
        controller.receive(snapA)
        let sawA = await waitUntil {
            tv.visibleRowsText(0..<3).contains(where: { $0.contains("FRAME_A") })
        }
        XCTAssertTrue(sawA)

        var replaced = false
        controller.replaceWithSnapshot(snapB) {
            Task { @MainActor in replaced = true }
        }
        let didReplace = await waitUntil {
            replaced
                && tv.visibleRowsText(0..<3).contains(where: { $0.contains("FRAME_B") })
                && !tv.visibleRowsText(0..<3).contains(where: { $0.contains("FRAME_A") })
        }
        XCTAssertTrue(didReplace, "Atomic snapshot replacement must replace stale text cleanly")
    }

    func testKumuClientGenerationIsolatesStaleCallbacks() async {
        final class Counter: @unchecked Sendable {
            private let lock = NSLock()
            var frames: [UInt64] = []
            var disconnects: [String] = []
            func addFrame(_ paneId: UInt64) {
                lock.lock()
                frames.append(paneId)
                lock.unlock()
            }
            func addDisconnect(_ reason: String) {
                lock.lock()
                disconnects.append(reason)
                lock.unlock()
            }
        }

        let client = KumuClient()
        let counter = Counter()
        await client.setFrameHandler { frame in
            counter.addFrame(frame.paneId)
        }
        await client.setDisconnectHandler { reason in
            counter.addDisconnect(reason)
        }

        let gen1 = await client.beginTestConnectionGeneration()
        let gen2 = await client.beginTestConnectionGeneration()
        XCTAssertNotEqual(gen1, gen2)

        let staleFrame = BinaryFrame(kind: .output, paneId: 10, payload: Data("old".utf8)).encode()
        let liveFrame = BinaryFrame(kind: .output, paneId: 20, payload: Data("new".utf8)).encode()

        // Stale generation message and error must be ignored completely.
        await client.handleIncomingMessage(.data(staleFrame), generation: gen1)
        await client.handleReceiveError("stale socket closed", generation: gen1)
        XCTAssertEqual(counter.frames, [])
        XCTAssertEqual(counter.disconnects, [])

        // Current generation message and error are delivered.
        await client.handleIncomingMessage(.data(liveFrame), generation: gen2)
        await client.handleReceiveError("live socket closed", generation: gen2)
        XCTAssertEqual(counter.frames, [20])
        XCTAssertEqual(counter.disconnects, ["live socket closed"])

        // Generation-fenced disconnect must ignore stale generations and close matching ones.
        let gen3 = await client.beginTestConnectionGeneration()
        await client.disconnect(ifGeneration: gen2)
        let afterStaleDisconnect = await client.currentGeneration
        XCTAssertEqual(afterStaleDisconnect, gen3)

        await client.disconnect(ifGeneration: gen3)
        let afterMatchingDisconnect = await client.currentGeneration
        XCTAssertNotEqual(afterMatchingDisconnect, gen3)
    }

    @MainActor
    func testCancelInFlightReconnectDoesNotSelfCancelOrStickReconnecting() async {
        let state = AppState(forTesting: true)
        state.testRefreshAfterConnectOverride = {}

        var connectCalls = 0
        var firstAttemptContinuation: CheckedContinuation<(HostInfo, UInt64), Error>?
        state.testDisconnectOverride = { _ in
            if let cont = firstAttemptContinuation {
                firstAttemptContinuation = nil
                cont.resume(throwing: KumuClientError.disconnected("cancelled"))
            }
        }
        state.testConnectOverride = { _, _, _ in
            connectCalls += 1
            let call = connectCalls
            if call == 1 {
                return try await withCheckedThrowingContinuation { cont in
                    firstAttemptContinuation = cont
                }
            }
            return (
                HostInfo(name: "Test Mac", version: "0.1.74", protocolVersion: 1, pid: 1, platform: "Darwin"),
                UInt64(call)
            )
        }

        // Start an in-flight reconnect (attempt 1) via `launchReconnect` so
        // `activeConnectTask` holds attempt 1 while `isConnecting == true`.
        state.launchReconnect(cancelInFlight: false, silent: false)
        let startedFirst = await waitUntil { state.isConnecting && connectCalls == 1 }
        XCTAssertTrue(startedFirst)

        // Trigger a foreground-resume `cancelInFlight: true` reconnect through
        // `launchReconnect`, which replaces `activeConnectTask` before attempt 2 runs.
        state.launchReconnect(cancelInFlight: true, silent: true)
        let completed = await waitUntil {
            state.isConnected && !state.isConnecting && !state.isReconnecting
        }

        XCTAssertTrue(completed, "Replacement attempt must complete instead of self-cancelling")
        XCTAssertEqual(connectCalls, 2)
        XCTAssertEqual(state.reconnectGeneration, 1)
    }

    @MainActor
    func testBackgroundCancelsInFlightReconnectAndBlocksLateCompletion() async {
        let state = AppState(forTesting: true)
        state.testRefreshAfterConnectOverride = {}

        var connectCalls = 0
        var staleContinuation: CheckedContinuation<(HostInfo, UInt64), Error>?
        var disconnectedGenerations: [UInt64?] = []

        state.testDisconnectOverride = { expectedGen in
            disconnectedGenerations.append(expectedGen)
        }
        state.testConnectOverride = { _, _, _ in
            connectCalls += 1
            let call = connectCalls
            if call == 1 {
                return try await withCheckedThrowingContinuation { cont in
                    staleContinuation = cont
                }
            }
            return (
                HostInfo(name: "Test Mac", version: "0.1.74", protocolVersion: 1, pid: 1, platform: "Darwin"),
                UInt64(call + 10)
            )
        }

        let staleTask = Task { await state.reconnectNow() }
        let startedStale = await waitUntil { state.isConnecting && staleContinuation != nil }
        XCTAssertTrue(startedStale)

        // Move to background while attempt 1 is still awaiting `connect`.
        state.handleSceneDidEnterBackground()
        XCTAssertFalse(state.isConnecting)
        XCTAssertFalse(state.isReconnecting)

        // Even if the stale connect resolves late while backgrounded, it must not
        // mark the app connected or bump `reconnectGeneration`.
        staleContinuation?.resume(returning: (
            HostInfo(name: "Stale Mac", version: "0.1.74", protocolVersion: 1, pid: 1, platform: "Darwin"),
            11
        ))
        staleContinuation = nil
        await staleTask.value

        XCTAssertFalse(state.isConnected)
        XCTAssertEqual(state.reconnectGeneration, 0)
        XCTAssertTrue(disconnectedGenerations.contains(11), "Late stale connection must be closed by generation")

        // Returning to foreground starts a fresh attempt that succeeds cleanly.
        state.handleSceneDidBecomeActive()
        let reconnected = await waitUntil { state.isConnected && !state.isReconnecting }
        XCTAssertTrue(reconnected)
        XCTAssertEqual(state.reconnectGeneration, 1)
        XCTAssertEqual(connectCalls, 2)
    }

    @MainActor
    func testBackgroundGraceExpiryRaceWithForegroundResumeDoesNotTearDownNewConnection() async {
        let state = AppState(forTesting: true)
        state.testRefreshAfterConnectOverride = {}
        state.setTerminalActive(true)
        state.seedConnectedForTesting(generation: 42)

        var capturedExpiry: (() -> Void)?
        var endedTaskIds: [UIBackgroundTaskIdentifier] = []
        var disconnectCalls: [UInt64?] = []

        state.testBeginBackgroundTaskOverride = { _, handler in
            capturedExpiry = handler
            return UIBackgroundTaskIdentifier(rawValue: 7)
        }
        state.testEndBackgroundTaskOverride = { id in
            endedTaskIds.append(id)
        }
        state.testPingOverride = { _ in }
        state.testDisconnectOverride = { expectedGen in
            disconnectCalls.append(expectedGen)
        }

        // Enter background (requests keep-alive), then return to foreground BEFORE
        // the system's queued expiration handler runs.
        state.handleSceneDidEnterBackground()
        XCTAssertNotNil(capturedExpiry)
        state.handleSceneDidBecomeActive()
        XCTAssertEqual(endedTaskIds, [UIBackgroundTaskIdentifier(rawValue: 7)])

        // Fire the stale expiration handler after returning to foreground.
        capturedExpiry?()
        try? await Task.sleep(for: .milliseconds(30))

        XCTAssertTrue(state.isConnected, "Stale expiry handler must not tear down foreground connection")
        XCTAssertTrue(disconnectCalls.isEmpty)

        // Now verify genuine background expiry ends the task synchronously and
        // fences disconnect to the expired generation.
        capturedExpiry = nil
        endedTaskIds.removeAll()
        state.handleSceneDidEnterBackground()
        XCTAssertNotNil(capturedExpiry)
        capturedExpiry?()

        let expired = await waitUntil { !state.isConnected && !endedTaskIds.isEmpty && disconnectCalls == [42] }
        XCTAssertTrue(expired, "Genuine background expiry must end background task and fence disconnect to gen 42")
    }

    @MainActor
    func testProbeInterruptedDuringInactiveRecoversOnActive() async {
        let state = AppState(forTesting: true)
        state.testRefreshAfterConnectOverride = {}
        state.seedConnectedForTesting(generation: 5)

        var pingCalls = 0
        var pingContinuation: CheckedContinuation<Void, Error>?
        var connectCalls = 0

        state.testPingOverride = { _ in
            pingCalls += 1
            if pingCalls == 1 {
                try await withCheckedThrowingContinuation { cont in
                    pingContinuation = cont
                }
            } else {
                throw KumuClientError.timedOut
            }
        }
        state.testDisconnectOverride = { _ in }
        state.testConnectOverride = { _, _, _ in
            connectCalls += 1
            return (
                HostInfo(name: "Test Mac", version: "0.1.74", protocolVersion: 1, pid: 1, platform: "Darwin"),
                UInt64(5 + connectCalls)
            )
        }

        // Background -> Active starts a foreground ping probe.
        state.handleSceneDidEnterBackground()
        state.handleSceneDidBecomeActive()
        let probeStarted = await waitUntil { pingCalls == 1 && pingContinuation != nil }
        XCTAssertTrue(probeStarted)

        // Pulling notification center (.inactive) while probe is in flight cancels
        // the probe and marks recovery pending.
        state.handleSceneWillResignActive()
        pingContinuation?.resume(throwing: KumuClientError.timedOut)
        pingContinuation = nil
        try? await Task.sleep(for: .milliseconds(20))

        // Returning to `.active` must re-verify and reconnect when ping fails,
        // rather than silently staying in a stale connected state.
        state.handleSceneDidBecomeActive()
        let recovered = await waitUntil { connectCalls == 1 && state.isConnected && state.reconnectGeneration == 1 }
        XCTAssertTrue(recovered, "Interrupted probe during .inactive must recover on returning to .active")
    }

    @MainActor
    func testTerminalControllerPaddingTapRespectsComposeGateAndMouseTracking() async {
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 393, height: 852))
        let vc = UIViewController()
        window.rootViewController = vc
        window.makeKeyAndVisible()

        let controller = TerminalController()
        let tv = KumuTerminalView(frame: CGRect(x: 10, y: 4, width: 373, height: 500))
        vc.view.addSubview(tv)
        window.layoutIfNeeded()
        controller.attach(view: tv)

        var keyboardState = TerminalKeyboardState()
        var dismissCount = 0
        tv.onWillBecomeFirstResponder = { isProgrammatic in
            switch keyboardState.decideTerminalFocusRequest(isProgrammatic: isProgrammatic) {
            case .allow:
                return true
            case .dismissCompose:
                dismissCount += 1
                keyboardState.clearFocus()
                return false
            }
        }

        // Compose focused -> tapping padding dismisses compose without focusing terminal.
        keyboardState.setComposeFocused(true)
        XCTAssertFalse(controller.handlePaddingTap())
        XCTAssertEqual(dismissCount, 1)
        XCTAssertFalse(tv.isFirstResponder)

        // Plain shell idle -> tapping padding focuses terminal.
        XCTAssertTrue(controller.handlePaddingTap())
        XCTAssertTrue(tv.isFirstResponder)
        controller.dismissKeyboard()
        XCTAssertFalse(tv.isFirstResponder)

        // Mouse-tracking TUI -> idle tap does not pop keyboard, but compose tap still dismisses compose.
        controller.receive(Data("\u{1B}[?1002h".utf8))
        let trackingEnabled = await waitUntil {
            tv.terminalInputStateSnapshot()?.mouseMode == Terminal.MouseMode.buttonEventTracking
        }
        XCTAssertTrue(trackingEnabled)

        XCTAssertFalse(controller.handlePaddingTap())
        XCTAssertFalse(tv.isFirstResponder)

        keyboardState.setComposeFocused(true)
        XCTAssertFalse(controller.handlePaddingTap())
        XCTAssertEqual(dismissCount, 2)
        XCTAssertFalse(tv.isFirstResponder)
    }
}

/// Captures everything the terminal view forwards to its delegate — exactly the
/// bytes that would reach the PTY.
private final class SpyTerminalDelegate: NSObject, TerminalViewDelegate {
    private(set) var sent: [Data] = []

    func sizeChanged(source: TerminalView, newCols: Int, newRows: Int) {}
    func setTerminalTitle(source: TerminalView, title: String) {}
    func hostCurrentDirectoryUpdate(source: TerminalView, directory: String?) {}
    func scrolled(source: TerminalView, position: Double) {}
    func requestOpenLink(source: TerminalView, link: String, params: [String: String]) {}
    func rangeChanged(source: TerminalView, startY: Int, endY: Int) {}
    func clipboardCopy(source: TerminalView, content: Data) {}

    func send(source: TerminalView, data: ArraySlice<UInt8>) {
        sent.append(Data(data))
    }

    func clear() {
        sent.removeAll()
    }

    /// Anything forwarded that is not a mouse report is a query reply that
    /// escaped, which is exactly what the mobile filter exists to prevent.
    var leakedReplies: [Data] {
        sent.filter { !KumuTerminalView.isMouseReportSequence([UInt8]($0)[...]) }
    }

    func describe() -> String {
        sent.compactMap { String(data: $0, encoding: .utf8) }.joined()
    }
}

/// Polls `condition` until it holds or the timeout expires, instead of sleeping
/// a fixed time: the feed queue and the main-thread hop both take a variable
/// amount of time on a loaded machine.
@MainActor
private func waitUntil(
    timeout: TimeInterval = 5,
    _ condition: () -> Bool
) async -> Bool {
    let deadline = Date().addingTimeInterval(timeout)
    while Date() < deadline {
        if condition() { return true }
        try? await Task.sleep(for: .milliseconds(10))
    }
    return condition()
}
