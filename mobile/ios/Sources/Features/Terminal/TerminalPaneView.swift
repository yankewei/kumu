import SwiftUI

struct TerminalPaneView: View {
    @Bindable var appState: AppState
    let initialPane: PaneSummary

    @State private var controller = TerminalController()
    @State private var fontSize: CGFloat = 11
    @State private var isAttaching = true
    @State private var isAttached = false
    @State private var errorMessage: String?
    @State private var sizeLabel: String = ""
    @State private var lastSentSize: (cols: Int, rows: Int)?
    @State private var resizeTask: Task<Void, Never>?
    @State private var composeText = ""

    private var livePane: PaneSummary {
        appState.panes.first(where: { $0.id == initialPane.id }) ?? initialPane
    }

    var body: some View {
        VStack(spacing: 0) {
            if let errorMessage {
                HStack(spacing: 8) {
                    Image(systemName: "exclamationmark.triangle.fill")
                    Text(errorMessage)
                        .lineLimit(2)
                    Spacer()
                }
                .font(.caption)
                .foregroundStyle(.orange)
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(Color.orange.opacity(0.14))
            }

            ZStack {
                SwiftTermView(
                    controller: controller,
                    fontSize: fontSize,
                    isInteractive: !livePane.exited,
                    onResize: { cols, rows in
                        scheduleResize(cols: cols, rows: rows)
                    },
                    onSendBytes: { data in
                        sendRawBytes(data)
                    }
                )
                .background(Color.white)

                if isAttaching {
                    ProgressView("Attaching...")
                        .padding(14)
                        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 12))
                }
            }

            if !livePane.exited {
                VStack(spacing: 0) {
                    Divider()
                    developerKeyBar
                    Divider()
                    composeBar
                }
                .background(.bar)
            } else {
                HStack {
                    Image(systemName: "stop.circle")
                    Text("Terminal session has exited")
                    Spacer()
                }
                .font(.caption)
                .foregroundStyle(.secondary)
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(.bar)
            }
        }
        .navigationTitle(livePane.displayTitle)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                HStack(spacing: 12) {
                    if !sizeLabel.isEmpty {
                        Text(sizeLabel)
                            .font(.caption2.monospaced())
                            .foregroundStyle(.secondary)
                    }
                    Button {
                        fontSize = max(8, fontSize - 1)
                    } label: {
                        Image(systemName: "textformat.size.smaller")
                    }
                    Button {
                        fontSize = min(18, fontSize + 1)
                    } label: {
                        Image(systemName: "textformat.size.larger")
                    }
                }
            }
        }
        .task(id: initialPane.id) {
            await attach()
        }
        .onDisappear {
            detach()
        }
    }

    private var developerKeyBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                keyButton("Esc", key: "escape")
                keyButton("Tab", key: "tab")
                keyButton("Ctrl-C", key: "ctrl-c", tint: .red)
                Divider().frame(height: 16)
                keyButton("↑", key: "up")
                keyButton("↓", key: "down")
                keyButton("←", key: "left")
                keyButton("→", key: "right")
                keyButton("⏎", key: "enter", tint: .blue)
                Divider().frame(height: 16)
                Button {
                    controller.focusKeyboard()
                } label: {
                    Label("Keys", systemImage: "keyboard")
                        .font(.caption2.weight(.semibold))
                        .padding(.horizontal, 8)
                        .padding(.vertical, 5)
                        .background(Color.secondary.opacity(0.16), in: RoundedRectangle(cornerRadius: 6))
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
        }
    }

    private var composeBar: some View {
        HStack(alignment: .bottom, spacing: 8) {
            TextField("Reply or /command...", text: $composeText, axis: .vertical)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .lineLimit(1...4)
                .submitLabel(.send)
                .onSubmit {
                    sendCompose()
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 7)
                .background(Color.secondary.opacity(0.12), in: RoundedRectangle(cornerRadius: 10))

            Button {
                sendCompose()
            } label: {
                Image(systemName: "arrow.up.circle.fill")
                    .font(.title2)
            }
            .disabled(composeText.isEmpty)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 7)
    }

    private func keyButton(_ label: String, key: String, tint: Color = .primary) -> some View {
        Button {
            sendKey(key)
        } label: {
            Text(label)
                .font(.caption.monospaced().weight(.semibold))
                .foregroundStyle(tint)
                .padding(.horizontal, 9)
                .padding(.vertical, 5)
                .background(Color.secondary.opacity(0.16), in: RoundedRectangle(cornerRadius: 6))
        }
    }

    private func attach() async {
        isAttaching = true
        isAttached = false
        lastSentSize = nil
        errorMessage = nil
        appState.registerTerminalHandler(paneId: initialPane.id) { frame in
            switch frame.kind {
            case .snapshot, .output:
                controller.feed(frame.payload)
            case .input:
                break
            }
        }
        do {
            let result = try await appState.client.paneAttach(paneId: initialPane.id)
            sizeLabel = "\(result.cols)×\(result.rows)"
            isAttaching = false
            isAttached = true
            // Take over the PTY viewport size so full-screen TUIs redraw cleanly
            // for the phone's exact column/row grid without cursor misalignment.
            if let grid = controller.currentGridSize() {
                scheduleResize(cols: grid.cols, rows: grid.rows)
            }
        } catch {
            errorMessage = error.localizedDescription
            isAttaching = false
        }
    }

    private func scheduleResize(cols: Int, rows: Int) {
        guard isAttached, cols >= 20, rows >= 5 else { return }
        if let last = lastSentSize, last.cols == cols, last.rows == rows {
            return
        }
        resizeTask?.cancel()
        resizeTask = Task {
            try? await Task.sleep(for: .milliseconds(120))
            guard !Task.isCancelled, isAttached else { return }
            do {
                controller.clearScreen()
                let res = try await appState.client.paneResize(
                    paneId: initialPane.id,
                    cols: UInt16(clamping: cols),
                    rows: UInt16(clamping: rows)
                )
                lastSentSize = (Int(res.cols), Int(res.rows))
                sizeLabel = "\(res.cols)×\(res.rows)"
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }

    private func detach() {
        resizeTask?.cancel()
        resizeTask = nil
        isAttached = false
        let paneId = initialPane.id
        appState.unregisterTerminalHandler(paneId: paneId)
        Task {
            try? await appState.client.paneDetach(paneId: paneId)
        }
    }

    private func sendKey(_ key: String) {
        let paneId = initialPane.id
        Task {
            do {
                _ = try await appState.client.sendKey(paneId: paneId, key: key)
                errorMessage = nil
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }

    private func sendRawBytes(_ data: Data) {
        let paneId = initialPane.id
        Task {
            do {
                try await appState.client.sendInput(paneId: paneId, bytes: data)
                errorMessage = nil
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }

    private func sendCompose() {
        let text = composeText
        guard !text.isEmpty else { return }
        composeText = ""
        let paneId = initialPane.id
        Task {
            do {
                _ = try await appState.client.sendText(paneId: paneId, text: text, enter: true)
                errorMessage = nil
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }
}
