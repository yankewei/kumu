import SwiftUI
import UIKit

enum DiffTarget: Identifiable, Hashable {
    case change(projectId: Int64, change: GitChange)
    case commit(projectId: Int64, commit: GitCommit)

    var id: String {
        switch self {
        case .change(let p, let c): return "change:\(p):\(c.id)"
        case .commit(let p, let c): return "commit:\(p):\(c.hash)"
        }
    }

    var title: String {
        switch self {
        case .change(_, let c): return c.fileName
        case .commit(_, let c): return c.short
        }
    }

    var subtitle: String {
        switch self {
        case .change(_, let c): return c.staged ? "已暂存 · \(c.directoryPath)" : "未暂存 · \(c.directoryPath)"
        case .commit(_, let c): return c.subject
        }
    }
}

private struct LineCommentTarget: Identifiable {
    let id = UUID()
    let filePath: String
    let lineNumber: Int
    let codePreview: String
    let qualifier: String
}

struct DiffViewerView: View {
    @Bindable var appState: AppState
    let pane: PaneSummary
    let target: DiffTarget
    let onDismiss: () -> Void
    let onCommentSent: () -> Void

    @Environment(\.colorScheme) private var colorScheme
    @State private var isLoading = true
    @State private var errorMessage: String?
    @State private var files: [DiffFile] = []
    @State private var truncated = false
    @State private var wrapLines = true
    @State private var commentTarget: LineCommentTarget?
    @State private var commentText = ""
    @State private var isSendingComment = false
    @State private var commentError: String?
    @State private var showPermissionConfirm = false
    @State private var toastMessage: String?

    private var canSendToAgent: Bool {
        pane.isAgent && !pane.exited && appState.isConnected
    }

    var body: some View {
        NavigationStack {
            ZStack(alignment: .top) {
                diffBody

                if let toastMessage {
                    Text(toastMessage)
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 14)
                        .padding(.vertical, 7)
                        .background(Color.black.opacity(0.78), in: Capsule())
                        .padding(.top, 12)
                        .transition(.opacity)
                }
            }
            .background(KumuTheme.background)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Button("关闭") {
                        onDismiss()
                    }
                }
                ToolbarItem(placement: .principal) {
                    VStack(spacing: 1) {
                        Text(target.title)
                            .font(.subheadline.weight(.semibold))
                            .lineLimit(1)
                        Text(target.subtitle)
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Button(wrapLines ? "不折行" : "折行") {
                        Haptics.selection()
                        wrapLines.toggle()
                    }
                    .font(.caption.weight(.semibold))
                }
            }
            .sheet(item: $commentTarget) { item in
                commentSheet(for: item)
                    .presentationDetents([.medium])
            }
        }
        .task {
            await loadDiff()
        }
    }

    @ViewBuilder
    private var diffBody: some View {
        if isLoading {
            VStack(spacing: 10) {
                ProgressView()
                Text("正在加载 Diff…")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if let errorMessage {
            ContentUnavailableView {
                Label("无法加载 Diff", systemImage: "exclamationmark.triangle")
            } description: {
                Text(errorMessage)
            } actions: {
                Button("重试") {
                    Task { await loadDiff() }
                }
                .buttonStyle(.bordered)
            }
        } else if files.isEmpty {
            ContentUnavailableView(
                "没有文本差异",
                systemImage: "doc.text",
                description: Text("该文件可能是空文件或无可展示的补丁。")
            )
        } else {
            VStack(spacing: 0) {
                if truncated {
                    HStack(spacing: 6) {
                        Image(systemName: "info.circle")
                        Text("补丁超过 1.2 MB，已截断显示。")
                        Spacer()
                    }
                    .font(.caption)
                    .foregroundStyle(KumuTheme.statusPermission)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 6)
                    .background(KumuTheme.statusPermission.opacity(0.14))
                }

                HStack(spacing: 6) {
                    Image(systemName: canSendToAgent ? "text.bubble" : "doc.on.doc")
                    Text(canSendToAgent ? "长按代码行或点右侧图标向 Agent 提意见" : "长按代码行可复制路径与行号")
                    Spacer()
                }
                .font(.caption2)
                .foregroundStyle(.secondary)
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(KumuTheme.secondarySurface)

                ScrollView(wrapLines ? .vertical : [.vertical, .horizontal]) {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(files) { file in
                            fileHeader(file)

                            if file.isBinary {
                                Text("二进制文件，无法展示文本差异")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .padding(14)
                            } else {
                                ForEach(file.hunks) { hunk in
                                    Text(hunk.header)
                                        .font(.system(size: 11, design: .monospaced))
                                        .foregroundStyle(KumuTheme.accent)
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                        .padding(.horizontal, 10)
                                        .padding(.vertical, 5)
                                        .background(KumuTheme.accent.opacity(0.09))

                                    ForEach(hunk.lines) { line in
                                        diffLineRow(file: file, line: line)
                                    }
                                }
                            }
                        }
                    }
                    .padding(.bottom, 28)
                }
                .background(Color(uiColor: KumuTheme.terminalBackground(for: colorScheme == .dark ? .dark : .light)))
            }
        }
    }

    private func fileHeader(_ file: DiffFile) -> some View {
        HStack(spacing: 6) {
            Image(systemName: "doc.text")
                .font(.caption2)
                .foregroundStyle(.secondary)
            Text(file.path)
                .font(.caption.monospaced().weight(.semibold))
                .foregroundStyle(.primary)
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer()
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(KumuTheme.secondarySurface)
    }

    private func diffLineRow(file: DiffFile, line: DiffLine) -> some View {
        let bg: Color = {
            switch line.kind {
            case .add: return KumuTheme.statusRunning.opacity(colorScheme == .dark ? 0.16 : 0.12)
            case .delete: return KumuTheme.statusFailed.opacity(colorScheme == .dark ? 0.18 : 0.12)
            case .context, .note: return .clear
            }
        }()
        let fg: Color = {
            switch line.kind {
            case .add: return KumuTheme.statusRunning
            case .delete: return KumuTheme.statusFailed
            case .note: return .secondary
            case .context: return Color(uiColor: KumuTheme.terminalForeground(for: colorScheme == .dark ? .dark : .light))
            }
        }()
        let sign: String = {
            switch line.kind {
            case .add: return "+"
            case .delete: return "-"
            case .context: return " "
            case .note: return ""
            }
        }()
        let displayLineNum = line.commentLineNumber.map(String.init) ?? ""

        return HStack(alignment: .top, spacing: 0) {
            Text(displayLineNum)
                .font(.system(size: 10.5, design: .monospaced))
                .foregroundStyle(.tertiary)
                .frame(width: 36, alignment: .trailing)
                .padding(.trailing, 6)

            Text(sign)
                .font(.system(size: 11.5, weight: .bold, design: .monospaced))
                .foregroundStyle(fg)
                .frame(width: 14, alignment: .center)

            Text(line.text.isEmpty ? " " : line.text)
                .font(.system(size: 11.5, design: .monospaced))
                .foregroundStyle(fg)
                .fixedSize(horizontal: !wrapLines, vertical: true)
                .frame(maxWidth: wrapLines ? .infinity : nil, alignment: .leading)
                .padding(.trailing, 6)

            if let num = line.commentLineNumber {
                Button {
                    openComment(filePath: file.path, lineNumber: num, code: line.text)
                } label: {
                    Image(systemName: canSendToAgent ? "plus.bubble" : "doc.on.doc")
                        .font(.system(size: 11))
                        .foregroundStyle(.tertiary)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.vertical, 2)
        .background(bg)
        .contentShape(Rectangle())
        .onLongPressGesture(minimumDuration: 0.35) {
            if let num = line.commentLineNumber {
                Haptics.mediumTap()
                openComment(filePath: file.path, lineNumber: num, code: line.text)
            }
        }
    }

    private func commentSheet(for item: LineCommentTarget) -> some View {
        NavigationStack {
            VStack(alignment: .leading, spacing: 12) {
                Text("\(item.filePath):\(item.lineNumber)\(item.qualifier)")
                    .font(.caption.monospaced().weight(.semibold))
                    .foregroundStyle(KumuTheme.accent)

                Text(item.codePreview)
                    .font(.system(size: 11.5, design: .monospaced))
                    .lineLimit(3)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(KumuTheme.secondarySurface, in: RoundedRectangle(cornerRadius: 8, style: .continuous))

                if canSendToAgent {
                    TextField("输入修改意见，将发送给 \(pane.agent ?? "Agent")…", text: $commentText, axis: .vertical)
                        .lineLimit(3...6)
                        .padding(10)
                        .background(KumuTheme.surface, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 10, style: .continuous)
                                .strokeBorder(KumuTheme.border, lineWidth: 1)
                        )

                    if let commentError {
                        Text(commentError)
                            .font(.caption)
                            .foregroundStyle(KumuTheme.statusFailed)
                    }

                    Button {
                        if pane.isWaiting && pane.attention == "permission" {
                            showPermissionConfirm = true
                        } else {
                            Task { await sendComment(item) }
                        }
                    } label: {
                        HStack {
                            Spacer()
                            if isSendingComment {
                                ProgressView().tint(.white)
                            } else {
                                Text("发送并回到终端")
                                    .fontWeight(.semibold)
                            }
                            Spacer()
                        }
                        .padding(.vertical, 11)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(KumuTheme.accent)
                    .disabled(commentText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || isSendingComment)
                    .confirmationDialog(
                        "Agent 正在等待权限确认",
                        isPresented: $showPermissionConfirm,
                        titleVisibility: .visible
                    ) {
                        Button("仍然发送评论") {
                            Task { await sendComment(item) }
                        }
                        Button("取消", role: .cancel) {}
                    } message: {
                        Text("此时发送文本可能被当作权限提示的输入，建议先处理权限或确认后再发。")
                    }
                } else {
                    Text("当前窗格不是运行中的 Agent，仅支持复制代码位置引用。")
                        .font(.caption)
                        .foregroundStyle(.secondary)

                    Button {
                        UIPasteboard.general.string = "[\(item.filePath):\(item.lineNumber)\(item.qualifier)]"
                        Haptics.lightTap()
                        commentTarget = nil
                        showToast("已复制行号引用")
                    } label: {
                        Label("复制引用", systemImage: "doc.on.doc")
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 6)
                    }
                    .buttonStyle(.borderedProminent)
                }

                Spacer()
            }
            .padding(16)
            .background(KumuTheme.background)
            .navigationTitle(canSendToAgent ? "向 Agent 提意见" : "代码位置")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("取消") {
                        commentTarget = nil
                    }
                }
            }
        }
    }

    private func openComment(filePath: String, lineNumber: Int, code: String) {
        let qualifier: String = {
            switch target {
            case .change(_, let c): return c.staged ? " (staged)" : ""
            case .commit(_, let c): return " @\(c.short)"
            }
        }()
        commentText = ""
        commentError = nil
        commentTarget = LineCommentTarget(
            filePath: filePath,
            lineNumber: lineNumber,
            codePreview: code,
            qualifier: qualifier
        )
    }

    private func sendComment(_ item: LineCommentTarget) async {
        let trimmed = commentText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        isSendingComment = true
        commentError = nil
        defer { isSendingComment = false }

        let message = "[\(item.filePath):\(item.lineNumber)\(item.qualifier)] \(trimmed)"
        do {
            _ = try await appState.client.sendText(paneId: pane.id, text: message, enter: true)
            Haptics.success()
            commentTarget = nil
            onCommentSent()
        } catch {
            commentError = error.localizedDescription
            Haptics.error()
        }
    }

    private func loadDiff() async {
        isLoading = true
        errorMessage = nil
        defer { isLoading = false }
        do {
            switch target {
            case .change(let projectId, let change):
                let res = try await appState.client.gitDiff(
                    projectId: projectId,
                    path: change.path,
                    staged: change.staged
                )
                self.files = UnifiedDiffParser.parse(res.patch, fallbackPath: res.path)
                self.truncated = res.truncated
            case .commit(let projectId, let commit):
                let res = try await appState.client.gitCommitDiff(projectId: projectId, hash: commit.hash)
                self.files = UnifiedDiffParser.parse(res.patch)
                self.truncated = res.truncated
            }
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    private func showToast(_ message: String) {
        withAnimation(.easeInOut(duration: 0.16)) {
            toastMessage = message
        }
        Task {
            try? await Task.sleep(for: .seconds(1.5))
            withAnimation(.easeInOut(duration: 0.2)) {
                if toastMessage == message {
                    toastMessage = nil
                }
            }
        }
    }
}
