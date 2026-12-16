import SwiftUI
import SwiftTerm
import UIKit

/// DEC private modes Kumu mirrors between the desktop VT and this emulator.
///
/// The desktop VT is the only side that answers the program's VT queries, so
/// the phone must never reply to them (see `KumuTerminalView.send(source:data:)`).
/// What the phone *does* have to mirror is the program's input modes — a
/// mouse-tracking TUI renders fine either way, but ignores every tap unless the
/// modes reach this side.
///
/// The sequence below must stay in step with `RemoteModes::ansi()` in
/// `crates/kumu-core/src/term/vt/types.rs`. That encoder puts a freshly attached
/// pane into the host's current modes; this one clears them before the next
/// pane's snapshot arrives. A mode added on one side only leaks across a pane
/// switch, so change both together.
enum TerminalModes {
    /// Drop a lingering synchronized-output hold, leave the alternate screen,
    /// clear every mouse tracking and coordinate format (so a mouse-enabled TUI
    /// cannot leave the next pane tracking), restore the default of the explicit
    /// boolean input modes, reset scroll margins and origin, restore autowrap,
    /// then wipe the screen and scrollback. The incoming snapshot ends by
    /// re-asserting the real modes, so anything set here is only a floor.
    static let resetOnReattach =
        "\u{1B}[?2026l"
        + "\u{1B}[?1049l"
        + "\u{1B}[?9l\u{1B}[?1000l\u{1B}[?1002l\u{1B}[?1003l"
        + "\u{1B}[?1005l\u{1B}[?1006l\u{1B}[?1015l\u{1B}[?1016l"
        + "\u{1B}[?1007h\u{1B}[?1l\u{1B}[?2004l"
        + "\u{1B}[r\u{1B}[?6l\u{1B}[?7h\u{1B}[0m\u{1B}[3J\u{1B}[2J\u{1B}[H"
}

/// Thread-safe bridge that lets WebSocket frames reach SwiftTerm without a hop
/// to the main thread.
///
/// `TerminalView.feed` is explicitly `nonisolated` in SwiftTerm and parses on
/// the calling thread, so feeding on a dedicated serial queue keeps large PTY
/// bursts (build logs, `cat`) off the main thread while preserving byte order.
final class TerminalFeed: @unchecked Sendable {
    private struct Chunk {
        let data: Data
        let onCommitted: (@Sendable () -> Void)?
    }

    private let lock = NSLock()
    private weak var view: KumuTerminalView?
    private var pending: [Chunk] = []
    private var overflowCommits: [@Sendable () -> Void] = []
    private var generation: UInt64 = 0
    private let queue = DispatchQueue(
        label: "one.kumu.mobile.terminal-feed",
        qos: .userInteractive
    )

    func attach(view: KumuTerminalView) {
        lock.lock()
        self.view = view
        let buffered = pending
        pending.removeAll(keepingCapacity: true)
        let trailingCommits = overflowCommits
        overflowCommits.removeAll(keepingCapacity: true)
        lock.unlock()
        for chunk in buffered {
            enqueue(chunk)
        }
        if !trailingCommits.isEmpty {
            enqueue(Chunk(data: Data()) {
                for callback in trailingCommits {
                    callback()
                }
            })
        }
    }

    func feed(_ data: Data, onCommitted: (@Sendable () -> Void)? = nil) {
        guard !data.isEmpty || onCommitted != nil else { return }
        let chunk = Chunk(data: data, onCommitted: onCommitted)
        lock.lock()
        let token = generation
        if view == nil {
            // Cap the backlog: if the view never attaches, do not grow forever.
            // Keep overflow commit callbacks separate so they never overwrite buffered output.
            if pending.count < 512 {
                pending.append(chunk)
            } else if let onCommitted {
                overflowCommits.append(onCommitted)
            }
            lock.unlock()
            return
        }
        lock.unlock()
        enqueue(chunk, token: token)
    }

    /// Drops buffered and in-flight bytes from a previous attachment so a
    /// reconnect cannot replay stale output after the new snapshot.
    func reset() {
        lock.lock()
        pending.removeAll(keepingCapacity: true)
        overflowCommits.removeAll(keepingCapacity: true)
        generation &+= 1
        lock.unlock()
    }

    /// Atomically clears stale queued output and feeds `resetOnReattach + data`
    /// in a single serial-queue dispatch so SwiftTerm parses the reset and full
    /// snapshot together without rendering an intermediate blank frame.
    func replaceWithSnapshot(_ data: Data, onCommitted: (@Sendable () -> Void)? = nil) {
        var combined = Data(capacity: TerminalModes.resetOnReattach.utf8.count + data.count)
        combined.append(contentsOf: TerminalModes.resetOnReattach.utf8)
        combined.append(data)
        let chunk = Chunk(data: combined, onCommitted: onCommitted)

        lock.lock()
        pending.removeAll(keepingCapacity: true)
        overflowCommits.removeAll(keepingCapacity: true)
        generation &+= 1
        let token = generation
        if view == nil {
            pending.append(chunk)
            lock.unlock()
            return
        }
        lock.unlock()
        enqueue(chunk, token: token)
    }

    private func enqueue(_ chunk: Chunk) {
        lock.lock()
        let token = generation
        lock.unlock()
        enqueue(chunk, token: token)
    }

    private func enqueue(_ chunk: Chunk, token: UInt64) {
        queue.async { [weak self] in
            guard let self, self.isCurrent(token), let view = self.currentView else { return }
            if !chunk.data.isEmpty {
                let bytes = [UInt8](chunk.data)
                view.feedFromHost(bytes[...])
            }
            chunk.onCommitted?()
        }
    }

    private func isCurrent(_ token: UInt64) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return token == generation
    }

    private var currentView: KumuTerminalView? {
        lock.lock()
        defer { lock.unlock() }
        return view
    }
}

enum TerminalKeyboardFocus: Equatable {
    case none
    case compose
    case terminal
}

enum TerminalFocusRequestOutcome: Equatable {
    case allow
    case dismissCompose
}

enum ComposerPanelMode: Equatable {
    /// No active input focus: show developer key strip above the compose bar.
    case idle
    /// Compose TextField is focused: show single-row compose bar.
    case compose
    /// Terminal view is direct first responder: show single-row developer key bar
    /// with pinned compose-switch and keyboard-dismiss controls.
    case terminalDirect
}

enum KeyboardDismissPhase: Equatable, Sendable {
    /// No `keyboardWillHide` / `keyboardDidHide` notification observed yet.
    case pending
    /// `keyboardWillHide` received; keyboard dismissal animation is in flight.
    case animating
    /// `keyboardDidHide` received; keyboard dismissal animation has completed.
    case finished
}

/// Pure keyboard & responder state machine for `TerminalPaneView`.
///
/// Separates logical input focus (`focus`: where keystrokes go) from system
/// soft-keyboard visibility (`isSoftKeyboardVisible`: whether an on-screen
/// dismiss button should be shown, so attached hardware keyboards do not get a
/// no-op dismiss button).
struct TerminalKeyboardState: Equatable {
    var focus: TerminalKeyboardFocus = .none
    var isSoftKeyboardVisible: Bool = false
    /// True when the visible soft keyboard docks against the bottom of the
    /// window and compresses the terminal viewport (false for floating or
    /// non-overlapping iPad keyboards).
    var keyboardAffectsLayout: Bool = false
    /// True between `keyboardWillHide` and `keyboardDidHide`.
    var isKeyboardHiding: Bool = false
    /// Monotonic counter incremented on every `keyboardDidHide`.
    var keyboardHideGeneration: UInt64 = 0

    var panelMode: ComposerPanelMode {
        switch focus {
        case .none:
            return .idle
        case .compose:
            return .compose
        case .terminal:
            return .terminalDirect
        }
    }

    var showsDismissButton: Bool {
        isSoftKeyboardVisible
    }

    var shouldWaitForGridExpansionOnDismiss: Bool {
        isSoftKeyboardVisible && keyboardAffectsLayout
    }

    /// Docked soft keyboards span the full window width and touch the bottom
    /// edge; floating or Stage Manager keyboards that do not dock against the
    /// window's bottom edge will not expand the terminal grid on dismiss.
    static func keyboardFrameAffectsLayout(
        _ endFrameInWindow: CGRect,
        in windowBounds: CGRect?
    ) -> Bool {
        guard endFrameInWindow.height > 0 else { return false }
        guard let windowBounds, windowBounds.width > 0, windowBounds.height > 0 else {
            return true
        }
        let overlap = endFrameInWindow.intersection(windowBounds)
        guard !overlap.isNull, overlap.height > 0 else { return false }
        return overlap.width >= windowBounds.width - 2
            && overlap.maxY >= windowBounds.maxY - 2
    }

    mutating func setComposeFocused(_ focused: Bool) {
        if focused {
            focus = .compose
        } else if focus == .compose {
            focus = .none
        }
    }

    mutating func setTerminalFocused(_ focused: Bool) {
        if focused {
            focus = .terminal
        } else if focus == .terminal {
            focus = .none
        }
    }

    mutating func applyKeyboardWillShow(frameHeight: CGFloat, affectsLayout: Bool = true) {
        if frameHeight > 0 {
            isSoftKeyboardVisible = true
            keyboardAffectsLayout = affectsLayout
            isKeyboardHiding = false
        }
    }

    mutating func applyKeyboardWillHide() {
        isSoftKeyboardVisible = false
        keyboardAffectsLayout = false
        isKeyboardHiding = true
    }

    mutating func applyKeyboardDidHide() {
        isSoftKeyboardVisible = false
        keyboardAffectsLayout = false
        isKeyboardHiding = false
        keyboardHideGeneration &+= 1
    }

    mutating func clearFocus() {
        focus = .none
    }

    /// Gate for `KumuTerminalView.becomeFirstResponder()`.
    /// Tapping a plain shell while typing in the compose box should dismiss the
    /// compose keyboard instead of switching silently into direct terminal input.
    /// Explicit programmatic switches (e.g. the direct-keyboard button) bypass
    /// the gate.
    func decideTerminalFocusRequest(isProgrammatic: Bool) -> TerminalFocusRequestOutcome {
        if !isProgrammatic && focus == .compose {
            return .dismissCompose
        }
        return .allow
    }

    /// Interactive slash commands (e.g. `/usage`, `/model`, `/resume`) often
    /// open inline TUI panels that ignore compose text and require navigation
    /// keys (`Esc`, `↑`, `↓`, `PgUp`, `PgDn`). Dismissing the compose keyboard
    /// after sending expands the terminal and reveals the developer key bar.
    static func shouldDismissKeyboardAfterSend(_ text: String) -> Bool {
        text.trimmingCharacters(in: .whitespacesAndNewlines).hasPrefix("/")
    }

    /// Wait for the terminal grid to finish expanding after dismissing the soft
    /// keyboard so `pane.resize` (`SIGWINCH`) completes *before* a slash command
    /// like `/usage` opens its modal. Some TUIs (notably `agy`) emit `CSI 3 J`
    /// on `SIGWINCH` without re-printing conversation history while a modal is
    /// open, which would otherwise wipe scrollback right after `/usage` appears.
    static func settleGridAfterKeyboardDismiss(
        previousGrid: (cols: Int, rows: Int)?,
        pollInterval: Duration = .milliseconds(16),
        maxWaitForChangeTicks: Int = 22,
        maxWaitPendingTicks: Int = 6,
        requiredStableTicks: Int = 5,
        postHideStableTicks: Int = 2,
        maxSettleTicks: Int = 22,
        dismissPhase: (@Sendable () async -> KeyboardDismissPhase)? = nil,
        currentGrid: @escaping @Sendable () async -> (cols: Int, rows: Int)?
    ) async -> (cols: Int, rows: Int)? {
        guard let previousGrid else {
            return await currentGrid()
        }
        var latest = await currentGrid()
        var postHideUnchangedTicks = 0
        if latest.map({ $0 == previousGrid }) ?? true, maxWaitForChangeTicks > 0 {
            for tick in 1...maxWaitForChangeTicks {
                if pollInterval > .zero {
                    try? await Task.sleep(for: pollInterval)
                }
                guard !Task.isCancelled else { return latest }
                latest = await currentGrid()
                if let current = latest, current != previousGrid {
                    break
                }
                if let dismissPhase {
                    switch await dismissPhase() {
                    case .pending:
                        if tick >= maxWaitPendingTicks {
                            return latest
                        }
                    case .animating:
                        postHideUnchangedTicks = 0
                    case .finished:
                        postHideUnchangedTicks += 1
                        if postHideUnchangedTicks >= postHideStableTicks {
                            return latest
                        }
                    }
                }
            }
        }
        guard var stableGrid = latest, stableGrid != previousGrid else {
            return latest
        }
        var stableTicks = 0
        for _ in 0..<maxSettleTicks {
            if pollInterval > .zero {
                try? await Task.sleep(for: pollInterval)
            }
            guard !Task.isCancelled else { return stableGrid }
            guard let current = await currentGrid() else { continue }
            if current == stableGrid {
                stableTicks += 1
            } else {
                stableGrid = current
                stableTicks = 0
            }
            if let dismissPhase {
                switch await dismissPhase() {
                case .animating:
                    // Keep waiting while the system keyboard dismiss animation
                    // is still running, even if an intermediate row count
                    // persists across multiple frames.
                    continue
                case .finished:
                    if stableTicks >= postHideStableTicks {
                        return stableGrid
                    }
                case .pending:
                    if stableTicks >= requiredStableTicks {
                        return stableGrid
                    }
                }
            } else if stableTicks >= requiredStableTicks {
                return stableGrid
            }
        }
        return stableGrid
    }
}

enum TerminalAttachMode: Equatable, Sendable {
    /// First attach of a pane or after switching to a different pane:
    /// wait for layout settle, reset immediately, and cover until snapshot commits.
    case initial
    /// Re-attaching the same already-rendered pane after a reconnect or manual resync:
    /// keep the existing screen visible and replace atomically when the new snapshot arrives.
    case seamless
}

enum TerminalFrameAction: Equatable, Sendable {
    case ignore
    case applyInitialSnapshot(Data)
    case replaceSnapshotAtomically(Data)
    case skipIdenticalSnapshot
    case appendOutput(Data)
}

/// Thread-safe attempt/snapshot gate for terminal attachments.
///
/// Ensures stale frames from previous attach attempts and early `output` frames
/// arriving before the attempt's `snapshot` cannot corrupt the displayed buffer,
/// while allowing seamless reconnects to atomically replace the screen (or skip
/// re-feeding when the snapshot is byte-identical with no intervening live output).
final class TerminalAttachGate: @unchecked Sendable {
    private let lock = NSLock()
    private var currentAttempt: UInt64 = 0
    private var mode: TerminalAttachMode = .initial
    private var awaitingSnapshot = false
    private var allowIdenticalSkip = false
    private var lastCleanSnapshot: Data?

    static func attachMode(
        for paneId: UInt64,
        committedPaneId: UInt64?,
        hasLaidOutGrid: Bool
    ) -> TerminalAttachMode {
        if committedPaneId == paneId, hasLaidOutGrid {
            return .seamless
        }
        return .initial
    }

    func begin(attempt: UInt64, mode: TerminalAttachMode, allowIdenticalSkip: Bool) {
        lock.lock()
        currentAttempt = attempt
        self.mode = mode
        self.awaitingSnapshot = true
        self.allowIdenticalSkip = allowIdenticalSkip
        if mode == .initial {
            lastCleanSnapshot = nil
        }
        lock.unlock()
    }

    func accept(_ frame: BinaryFrame, attempt: UInt64) -> TerminalFrameAction {
        lock.lock()
        defer { lock.unlock() }
        guard attempt == currentAttempt else { return .ignore }

        switch frame.kind {
        case .snapshot:
            let payload = frame.payload
            let wasAwaiting = awaitingSnapshot
            awaitingSnapshot = false
            switch mode {
            case .initial:
                lastCleanSnapshot = payload
                return .applyInitialSnapshot(payload)
            case .seamless:
                if wasAwaiting, allowIdenticalSkip, let prev = lastCleanSnapshot, prev == payload {
                    return .skipIdenticalSnapshot
                }
                lastCleanSnapshot = payload
                return .replaceSnapshotAtomically(payload)
            }
        case .output:
            guard !awaitingSnapshot else { return .ignore }
            if !frame.payload.isEmpty {
                lastCleanSnapshot = nil
            }
            return .appendOutput(frame.payload)
        case .input:
            return .ignore
        }
    }

    func openOutputIfStillAwaiting(attempt: UInt64) {
        lock.lock()
        if attempt == currentAttempt, awaitingSnapshot {
            awaitingSnapshot = false
        }
        lock.unlock()
    }

    func invalidateCleanSnapshot() {
        lock.lock()
        lastCleanSnapshot = nil
        lock.unlock()
    }

    func reset() {
        lock.lock()
        currentAttempt = 0
        mode = .initial
        awaitingSnapshot = false
        allowIdenticalSkip = false
        lastCleanSnapshot = nil
        lock.unlock()
    }
}

/// Live terminal controller bridging binary VT frames into SwiftTerm's `TerminalView`.
@MainActor
final class TerminalController {
    fileprivate weak var view: KumuTerminalView?
    fileprivate var latestGridSize: (cols: Int, rows: Int)?
    var onSnapshotCommitted: ((UInt64) -> Void)?
    let attachGate = TerminalAttachGate()
    private let feed = TerminalFeed()

    func attach(view: KumuTerminalView) {
        self.view = view
        feed.attach(view: view)
    }

    /// Called from the WebSocket receive loop; never blocks the main thread.
    nonisolated func receive(_ data: Data, onCommitted: (@Sendable () -> Void)? = nil) {
        feed.feed(data, onCommitted: onCommitted)
    }

    nonisolated func replaceWithSnapshot(_ data: Data, onCommitted: (@Sendable () -> Void)? = nil) {
        feed.replaceWithSnapshot(data, onCommitted: onCommitted)
    }

    nonisolated func clearScreen() {
        attachGate.invalidateCleanSnapshot()
        feed.feed(Data("\u{1B}[2J\u{1B}[H".utf8))
    }

    func resetForReattach() {
        attachGate.invalidateCleanSnapshot()
        feed.reset()
        feed.feed(Data(TerminalModes.resetOnReattach.utf8))
    }

    func currentGridSize() -> (cols: Int, rows: Int)? {
        if let latestGridSize {
            return latestGridSize
        }
        // Only fall back to `terminalDimensions` after UIKit has laid out a
        // non-zero frame; before that SwiftTerm still reports its default 80x25.
        guard let view, view.hasLaidOutGrid, view.bounds.width > 0, view.bounds.height > 0 else {
            return nil
        }
        let dims = view.terminalDimensions
        guard dims.cols >= 20, dims.rows >= 5 else {
            return nil
        }
        return (cols: dims.cols, rows: dims.rows)
    }

    /// Explicitly focuses the terminal for direct keyboard input, bypassing the
    /// compose-active focus gate (used by the direct-keyboard button).
    @discardableResult
    func focusKeyboardProgrammatically() -> Bool {
        guard let view else { return false }
        return view.focusProgrammatically()
    }

    /// Mirrors a single tap inside `KumuTerminalView` when the user taps the
    /// outer canvas padding: dismisses the compose keyboard if focused, or
    /// focuses the terminal for plain shells while leaving mouse-tracking TUIs
    /// unfocused (consistent with `TerminalView.singleTap`).
    @discardableResult
    func handlePaddingTap() -> Bool {
        guard let view, !view.isFirstResponder else { return false }
        if let modes = view.terminalInputStateSnapshot(),
           view.allowMouseReporting,
           modes.mouseMode != .off
        {
            _ = view.onWillBecomeFirstResponder?(false)
            return false
        }
        return view.becomeFirstResponder()
    }

    func dismissKeyboard() {
        _ = view?.resignFirstResponder()
    }

    /// Snap the viewport back to the live bottom row and re-engage auto-follow
    /// if the user previously dragged up into scrollback history.
    func scrollToBottom() {
        view?.scrollTo(row: .max, notifyAccessibility: false)
    }

    func keyboardFrameAffectsLayout(_ screenEndFrame: CGRect) -> Bool {
        guard let window = view?.window else {
            return TerminalKeyboardState.keyboardFrameAffectsLayout(screenEndFrame, in: nil)
        }
        let localEndFrame = window.convert(screenEndFrame, from: nil)
        return TerminalKeyboardState.keyboardFrameAffectsLayout(localEndFrame, in: window.bounds)
    }

}

/// `TerminalView` subclass that suppresses automatic VT query and host-state
/// responses (DA1, CSI 14t, CPR, OSC 10/11, DECRQM, focus/color/size reports,
/// etc.) because Kumu Desktop's Ghostty VT already answers PTY queries;
/// forwarding a second reply from SwiftTerm injects duplicate/late escape
/// sequences into TUIs like OpenCode.
///
/// User keyboard and paste events bypass `send(source: Terminal, data:)` and
/// call `terminalDelegate?.send` directly, whereas SwiftTerm's touch mouse
/// clicks and wheel scrolls go through `Terminal.sendEvent -> sendResponse ->
/// send(source: Terminal, data:)`. We therefore forward mouse report packets
/// emitted outside host `feed` parsing so mouse-tracking TUIs scroll and click
/// properly on mobile.
final class KumuTerminalView: TerminalView {
    private nonisolated static let feedingThreadKey = "one.kumu.mobile.terminal-feeding"

    /// Gate evaluated before accepting first responder. Return `false` to reject
    /// focus (for example, to dismiss the compose keyboard when single-tapping a
    /// non-mouse-tracking shell). Note that SwiftTerm only calls
    /// `becomeFirstResponder()` on plain-shell single-tap, mouse-tracking
    /// double-tap, and long-press (whose return value SwiftTerm ignores before
    /// showing its context menu), so plain-shell double-tap word selection does
    /// not pass through this gate. `isProgrammatic` is `true` only for
    /// `focusProgrammatically()`.
    var onWillBecomeFirstResponder: ((_ isProgrammatic: Bool) -> Bool)?

    /// Called when `becomeFirstResponder()` or `resignFirstResponder()` actually
    /// succeeds so SwiftUI can mirror responder state accurately.
    var onFirstResponderChanged: ((Bool) -> Void)?

    private var allowNextProgrammaticFocus = false
    /// Becomes `true` once UIKit completes a non-zero `layoutSubviews()` pass
    /// and SwiftTerm has recomputed its grid from the real view bounds.
    private(set) var hasLaidOutGrid = false
    private var hasAttemptedMetalEnable = false

    override func didMoveToWindow() {
        super.didMoveToWindow()
        guard window != nil, !hasAttemptedMetalEnable else { return }
        hasAttemptedMetalEnable = true
        // SwiftTerm requires enabling the GPU renderer only after the view is
        // attached to a window. Fall back silently to Core Graphics if unavailable.
        try? setUseMetal(true)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        if bounds.width > 0, bounds.height > 0 {
            hasLaidOutGrid = true
        }
    }

    @discardableResult
    func focusProgrammatically() -> Bool {
        allowNextProgrammaticFocus = true
        defer { allowNextProgrammaticFocus = false }
        return becomeFirstResponder()
    }

    override func becomeFirstResponder() -> Bool {
        let isProgrammatic = allowNextProgrammaticFocus
        allowNextProgrammaticFocus = false
        if let gate = onWillBecomeFirstResponder, !gate(isProgrammatic) {
            return false
        }
        let became = super.becomeFirstResponder()
        if became {
            onFirstResponderChanged?(true)
        }
        return became
    }

    override func resignFirstResponder() -> Bool {
        let resigned = super.resignFirstResponder()
        if resigned {
            onFirstResponderChanged?(false)
        }
        return resigned
    }

    /// Feed bytes that came from the host PTY. While this runs, `send` drops
    /// everything: any response `feed` provokes is a reply to a query the
    /// desktop VT already answered.
    ///
    /// The flag lives in the thread dictionary because `feed(byteArray:)` is
    /// `nonisolated` and parses synchronously on the calling thread, which is
    /// the feed queue. If SwiftTerm ever moves parsing off that thread the flag
    /// would stop covering it — the depth counter (rather than a bool) is there
    /// so nested feeds, and a throw out of `feed`, restore the previous state
    /// exactly.
    nonisolated func feedFromHost(_ bytes: ArraySlice<UInt8>) {
        let dict = Thread.current.threadDictionary
        let depth = (dict[Self.feedingThreadKey] as? Int) ?? 0
        dict[Self.feedingThreadKey] = depth + 1
        defer {
            if depth == 0 {
                dict.removeObject(forKey: Self.feedingThreadKey)
            } else {
                dict[Self.feedingThreadKey] = depth
            }
        }
        feed(byteArray: bytes)
    }

    nonisolated override func send(source: Terminal, data: ArraySlice<UInt8>) {
        let isFeeding = ((Thread.current.threadDictionary[Self.feedingThreadKey] as? Int) ?? 0) > 0
        guard !isFeeding, Self.isMouseReportSequence(data) else { return }
        super.send(source: source, data: data)
    }

    /// Returns true for standard terminal mouse reports generated by SwiftTerm
    /// (`mousePacketBytes`): X10/UTF-8 (`CSI M ...`), SGR/SGR-Pixels
    /// (`CSI < Pb;Px;Py M/m`), and Urxvt (`CSI Pb;Px;Py M`).
    ///
    /// The whole slice must be exactly one packet. That holds because
    /// SwiftTerm's `sendEvent`/`sendMotion` call `sendResponse` once per event;
    /// a concatenated payload is rejected rather than half-forwarded, so a
    /// future SwiftTerm that starts batching shows up as a failing test rather
    /// than as dropped clicks.
    nonisolated static func isMouseReportSequence(_ data: ArraySlice<UInt8>) -> Bool {
        guard !data.isEmpty else { return false }
        let start: Int
        if data.count >= 2, data[data.startIndex] == 0x1B, data[data.index(after: data.startIndex)] == 0x5B {
            start = data.index(data.startIndex, offsetBy: 2)
        } else if data[data.startIndex] == 0x9B {
            start = data.index(after: data.startIndex)
        } else {
            return false
        }
        let body = data[start...]
        guard let first = body.first else { return false }

        // X10 / UTF-8 mouse report: CSI M Cb Cx Cy (UTF-8 coords may be multi-byte).
        if first == UInt8(ascii: "M") {
            return body.count >= 4
        }

        // SGR / SGR-Pixels mouse report: CSI < Pb ; Px ; Py M/m
        if first == UInt8(ascii: "<") {
            guard let last = body.last,
                  last == UInt8(ascii: "M") || last == UInt8(ascii: "m")
            else {
                return false
            }
            let params = body.dropFirst().dropLast()
            return isThreeDecimalParams(params)
        }

        // URxvt mouse report: CSI Pb ; Px ; Py M
        if body.last == UInt8(ascii: "M") {
            return isThreeDecimalParams(body.dropLast())
        }

        return false
    }

    /// Exactly three decimal parameters separated by `;`. Deliberately exact
    /// rather than "at least": this is the last gate before a byte reaches the
    /// PTY, and a non-mouse reply that happened to carry three numbers would be
    /// worse than dropping a mouse extension we do not speak.
    private nonisolated static func isThreeDecimalParams(_ bytes: ArraySlice<UInt8>) -> Bool {
        var semicolons = 0
        var hasDigitInCurrent = false
        for byte in bytes {
            if byte >= UInt8(ascii: "0"), byte <= UInt8(ascii: "9") {
                hasDigitInCurrent = true
            } else if byte == UInt8(ascii: ";") {
                guard hasDigitInCurrent else { return false }
                semicolons += 1
                hasDigitInCurrent = false
            } else {
                return false
            }
        }
        return semicolons == 2 && hasDigitInCurrent
    }
}

struct SwiftTermView: UIViewRepresentable {
    let controller: TerminalController
    let fontSize: CGFloat
    let colorScheme: ColorScheme
    let isInteractive: Bool
    let keyboardState: TerminalKeyboardState
    let onResize: (Int, Int) -> Void
    let onSendBytes: (Data) -> Void
    let onTerminalFocusChanged: (Bool) -> Void
    let onDismissCompose: () -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(
            controller: controller,
            isInteractive: isInteractive,
            colorScheme: colorScheme,
            keyboardState: keyboardState,
            onResize: onResize,
            onSendBytes: onSendBytes,
            onTerminalFocusChanged: onTerminalFocusChanged,
            onDismissCompose: onDismissCompose
        )
    }

    /// Hold the initial attach scrollback (up to 1,500 rows) plus subsequent
    /// live agent output without prematurely evicting earlier lines.
    static let scrollbackLines = 2_500

    func makeUIView(context: Context) -> TerminalView {
        let tv = KumuTerminalView(
            frame: .zero,
            font: UIFont.monospacedSystemFont(ofSize: fontSize, weight: .regular),
            options: TerminalOptions(scrollback: Self.scrollbackLines)
        )
        tv.terminalDelegate = context.coordinator
        // Do NOT set `tv.backgroundColor`: SwiftTerm relies on `isOpaque = false`
        // + `layer.backgroundColor` so `context.clear(dirtyRect)` stays transparent
        // instead of clearing an opaque backing store to black.
        tv.isOpaque = false
        // Prevent UIKit's NavigationStack safe-area auto-insets from shifting
        // the scroll view's contentOffset on full-screen TUIs.
        tv.contentInsetAdjustmentBehavior = .never
        tv.inputAccessoryView = nil
        // Dismiss the software keyboard when dragging scrollback in a plain shell.
        // Mouse-tracking TUIs switch UIScrollView's pan to 2 touches and handle
        // single-finger drags via `panMouseGesture`, so TUI scrolling is unaffected.
        tv.keyboardDismissMode = .onDrag
        tv.isUserInteractionEnabled = true
        let coordinator = context.coordinator
        tv.onWillBecomeFirstResponder = { [weak coordinator] isProgrammatic in
            guard let coordinator else { return true }
            switch coordinator.keyboardState.decideTerminalFocusRequest(isProgrammatic: isProgrammatic) {
            case .allow:
                return true
            case .dismissCompose:
                DispatchQueue.main.async {
                    coordinator.onDismissCompose()
                }
                return false
            }
        }
        tv.onFirstResponderChanged = { [weak coordinator] isFocused in
            DispatchQueue.main.async {
                coordinator?.onTerminalFocusChanged(isFocused)
            }
        }
        applyTheme(to: tv, scheme: colorScheme)
        controller.attach(view: tv)
        return tv
    }

    static func dismantleUIView(_ uiView: TerminalView, coordinator: Coordinator) {
        closeWhenMetalIsIdle(uiView)
    }

    @MainActor
    private static func closeWhenMetalIsIdle(_ view: TerminalView) {
        guard !view.updateUiClosed() else { return }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { @MainActor in
            closeWhenMetalIsIdle(view)
        }
    }

    func updateUIView(_ uiView: TerminalView, context: Context) {
        context.coordinator.isInteractive = isInteractive
        context.coordinator.keyboardState = keyboardState
        context.coordinator.onResize = onResize
        context.coordinator.onSendBytes = onSendBytes
        context.coordinator.onTerminalFocusChanged = onTerminalFocusChanged
        context.coordinator.onDismissCompose = onDismissCompose

        if abs(uiView.font.pointSize - fontSize) > 0.1 {
            uiView.font = UIFont.monospacedSystemFont(ofSize: fontSize, weight: .regular)
        }

        if context.coordinator.colorScheme != colorScheme {
            context.coordinator.colorScheme = colorScheme
            applyTheme(to: uiView, scheme: colorScheme)
            uiView.setNeedsDisplay()
        }
    }

    private func applyTheme(to tv: TerminalView, scheme: ColorScheme) {
        let style: UIUserInterfaceStyle = scheme == .dark ? .dark : .light
        let bg = KumuTheme.terminalBackground(for: style)
        tv.nativeBackgroundColor = bg
        tv.nativeForegroundColor = KumuTheme.terminalForeground(for: style)
        tv.caretColor = KumuTheme.terminalCaret(for: style)
        tv.layer.backgroundColor = bg.cgColor
        tv.installColors(scheme == .dark ? Self.darkAnsiPalette : Self.lightAnsiPalette)
    }

    private static let lightAnsiPalette: [SwiftTerm.Color] = [
        rgb(0x1C, 0x1C, 0x1E), // black
        rgb(0xC9, 0x2A, 0x2A), // red
        rgb(0x2B, 0x8A, 0x3E), // green
        rgb(0xB0, 0x72, 0x19), // yellow
        rgb(0x18, 0x64, 0xAB), // blue
        rgb(0x86, 0x2E, 0x9C), // magenta
        rgb(0x0B, 0x72, 0x85), // cyan
        rgb(0x6C, 0x75, 0x7D), // white (muted gray on white bg)
        rgb(0x49, 0x50, 0x57), // bright black
        rgb(0xE0, 0x31, 0x31), // bright red
        rgb(0x2F, 0x9E, 0x44), // bright green
        rgb(0xC8, 0x7D, 0x0A), // bright yellow
        rgb(0x1C, 0x7E, 0xD6), // bright blue
        rgb(0xAE, 0x3E, 0xC9), // bright magenta
        rgb(0x10, 0x98, 0xAD), // bright cyan
        rgb(0x11, 0x11, 0x11), // bright white (dark ink on white bg)
    ]

    /// Aligned with Kumu Desktop's `themes/dark.json`.
    private static let darkAnsiPalette: [SwiftTerm.Color] = [
        rgb(0x2C, 0x31, 0x3B), // black
        rgb(0xE0, 0x6C, 0x75), // red
        rgb(0x98, 0xC3, 0x79), // green
        rgb(0xE5, 0xC0, 0x7B), // yellow
        rgb(0x62, 0xAD, 0xEF), // blue
        rgb(0xBC, 0x74, 0xD2), // magenta
        rgb(0x56, 0xB6, 0xC2), // cyan
        rgb(0xB8, 0xBE, 0xC8), // white
        rgb(0x63, 0x6A, 0x75), // bright black
        rgb(0xEF, 0x8A, 0x92), // bright red
        rgb(0xB0, 0xDD, 0x97), // bright green
        rgb(0xF2, 0xCF, 0x9C), // bright yellow
        rgb(0x7F, 0xC2, 0xFF), // bright blue
        rgb(0xD0, 0x9C, 0xE0), // bright magenta
        rgb(0x7F, 0xD0, 0xDA), // bright cyan
        rgb(0xEB, 0xEE, 0xF2), // bright white
    ]

    private static func rgb(_ r: UInt8, _ g: UInt8, _ b: UInt8) -> SwiftTerm.Color {
        SwiftTerm.Color(
            red: UInt16(r) * 257,
            green: UInt16(g) * 257,
            blue: UInt16(b) * 257
        )
    }

    final class Coordinator: NSObject, TerminalViewDelegate {
        let controller: TerminalController
        var isInteractive: Bool
        var colorScheme: ColorScheme
        var keyboardState: TerminalKeyboardState
        var onResize: (Int, Int) -> Void
        var onSendBytes: (Data) -> Void
        var onTerminalFocusChanged: (Bool) -> Void
        var onDismissCompose: () -> Void

        init(
            controller: TerminalController,
            isInteractive: Bool,
            colorScheme: ColorScheme,
            keyboardState: TerminalKeyboardState,
            onResize: @escaping (Int, Int) -> Void,
            onSendBytes: @escaping (Data) -> Void,
            onTerminalFocusChanged: @escaping (Bool) -> Void,
            onDismissCompose: @escaping () -> Void
        ) {
            self.controller = controller
            self.isInteractive = isInteractive
            self.colorScheme = colorScheme
            self.keyboardState = keyboardState
            self.onResize = onResize
            self.onSendBytes = onSendBytes
            self.onTerminalFocusChanged = onTerminalFocusChanged
            self.onDismissCompose = onDismissCompose
        }

        func sizeChanged(source: TerminalView, newCols: Int, newRows: Int) {
            guard newCols > 0, newRows > 0 else { return }
            if Thread.isMainThread {
                MainActor.assumeIsolated {
                    controller.latestGridSize = (cols: newCols, rows: newRows)
                }
            }
            DispatchQueue.main.async { [controller, onResize] in
                controller.latestGridSize = (cols: newCols, rows: newRows)
                onResize(newCols, newRows)
            }
        }

        func setTerminalTitle(source: TerminalView, title: String) {}
        func hostCurrentDirectoryUpdate(source: TerminalView, directory: String?) {}
        func scrolled(source: TerminalView, position: Double) {}
        func requestOpenLink(source: TerminalView, link: String, params: [String: String]) {}
        func rangeChanged(source: TerminalView, startY: Int, endY: Int) {}

        func clipboardCopy(source: TerminalView, content: Data) {
            if let str = String(data: content, encoding: .utf8) {
                UIPasteboard.general.string = str
            }
        }

        func send(source: TerminalView, data: ArraySlice<UInt8>) {
            guard isInteractive, !data.isEmpty else { return }
            onSendBytes(Data(data))
        }
    }
}
