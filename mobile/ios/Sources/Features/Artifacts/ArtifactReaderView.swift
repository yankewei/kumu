import SwiftUI
import UIKit

struct ArtifactReaderView: View {
    @Bindable var appState: AppState
    let artifact: ArtifactMeta
    let onDismiss: () -> Void

    @Environment(\.colorScheme) private var colorScheme
    @State private var isLoading = true
    @State private var errorMessage: String?
    @State private var textContent = ""
    @State private var truncated = false
    @State private var openHandle: ArtifactOpenResult?
    @State private var fontSize: Double = 14
    @State private var wrapText = true
    @State private var htmlReloadToken = 0
    @State private var toastMessage: String?
    @State private var pendingExternalURL: URL?
    @State private var isDismissed = false

    var body: some View {
        NavigationStack {
            ZStack(alignment: .top) {
                contentBody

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
                        closeAndDismiss()
                    }
                }
                ToolbarItem(placement: .principal) {
                    VStack(spacing: 1) {
                        Text(artifact.title)
                            .font(.subheadline.weight(.semibold))
                            .lineLimit(1)
                        Text("\(artifact.kind.displayName) · \(artifact.agent)")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    trailingControls
                }
            }
            .confirmationDialog(
                "打开外部链接？",
                isPresented: Binding(
                    get: { pendingExternalURL != nil },
                    set: { if !$0 { pendingExternalURL = nil } }
                ),
                titleVisibility: .visible
            ) {
                if let url = pendingExternalURL {
                    Button("在 Safari 中打开") {
                        UIApplication.shared.open(url)
                        pendingExternalURL = nil
                    }
                }
                Button("取消", role: .cancel) {
                    pendingExternalURL = nil
                }
            } message: {
                Text(pendingExternalURL?.absoluteString ?? "")
            }
        }
        .task {
            await loadArtifact()
        }
        .onChange(of: appState.reconnectGeneration) { _, _ in
            guard !isDismissed else { return }
            Task { await loadArtifact() }
        }
        .onDisappear {
            isDismissed = true
            closeRemoteHandleIfNeeded()
        }
    }

    @ViewBuilder
    private var trailingControls: some View {
        switch artifact.kind {
        case .markdown:
            Button {
                cycleFontSize()
            } label: {
                Text("Aa")
                    .font(.subheadline.weight(.semibold))
            }
        case .html:
            Button {
                htmlReloadToken += 1
            } label: {
                Image(systemName: "arrow.clockwise")
            }
        case .text:
            HStack(spacing: 12) {
                Button(wrapText ? "不折行" : "折行") {
                    wrapText.toggle()
                }
                .font(.caption.weight(.semibold))
                Button {
                    UIPasteboard.general.string = textContent
                    showToast("已复制全文")
                } label: {
                    Image(systemName: "doc.on.doc")
                }
            }
        }
    }

    @ViewBuilder
    private var contentBody: some View {
        if isLoading {
            VStack(spacing: 10) {
                ProgressView()
                Text("正在加载产物…")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if let errorMessage {
            ContentUnavailableView {
                Label("无法打开产物", systemImage: "exclamationmark.triangle")
            } description: {
                Text(errorMessage)
            } actions: {
                Button("重试") {
                    Task { await loadArtifact() }
                }
                .buttonStyle(.bordered)
            }
        } else {
            VStack(spacing: 0) {
                if truncated {
                    HStack(spacing: 6) {
                        Image(systemName: "info.circle")
                        Text("内容超过 1.2 MB，已截断显示。")
                        Spacer()
                    }
                    .font(.caption)
                    .foregroundStyle(KumuTheme.statusPermission)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 7)
                    .background(KumuTheme.statusPermission.opacity(0.14))
                }

                switch artifact.kind {
                case .markdown:
                    MarkdownWebView(
                        markdown: textContent,
                        fontSize: fontSize,
                        isDark: colorScheme == .dark,
                        baseOrigin: markdownBaseOrigin,
                        onCopyCode: { _ in
                            Haptics.lightTap()
                            showToast("已复制代码")
                        }
                    )
                case .html:
                    if let url = htmlEntryURL, let handle = openHandle {
                        VStack(spacing: 0) {
                            HStack(spacing: 6) {
                                Image(systemName: "lock.shield")
                                Text("本地隔离预览 · 外部跳转已拦截")
                                Spacer()
                            }
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .background(KumuTheme.secondarySurface)

                            SandboxedHtmlWebView(
                                url: url,
                                cookieName: handle.cookieName,
                                cookieToken: handle.cookieToken,
                                cookiePath: resolvedCookiePath(for: handle),
                                secure: handle.secure ?? (url.scheme?.lowercased() == "https"),
                                reloadToken: htmlReloadToken,
                                onBlockedExternalURL: { external in
                                    pendingExternalURL = external
                                }
                            )
                        }
                    } else {
                        ContentUnavailableView("无效的产物地址", systemImage: "globe")
                    }
                case .text:
                    ScrollView(wrapText ? .vertical : [.vertical, .horizontal]) {
                        Text(textContent)
                            .font(.system(size: fontSize - 1.5, design: .monospaced))
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(14)
                    }
                    .background(KumuTheme.surface)
                }
            }
        }
    }

    private func resolvedArtifactURL(for handle: ArtifactOpenResult) -> URL? {
        if let prefix = handle.pathPrefix, !prefix.isEmpty,
           let base = appState.activeEndpoint?.httpBaseURL {
            let trimmedBase = base.absoluteString.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
            let cleanPrefix = prefix.hasPrefix("/") ? prefix : "/\(prefix)"
            let cleanEntry = handle.entryPath.hasPrefix("/") ? String(handle.entryPath.dropFirst()) : handle.entryPath
            return URL(string: "\(trimmedBase)\(cleanPrefix)/\(cleanEntry)")
        }
        let trimmedHost = appState.host.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedHost.isEmpty else { return nil }
        return URL(string: "http://\(trimmedHost):\(handle.port)/\(handle.entryPath)")
    }

    private func resolvedCookiePath(for handle: ArtifactOpenResult) -> String {
        let raw = handle.cookiePath ?? "/"
        let cleanRaw = raw.hasPrefix("/") ? raw : "/\(raw)"
        guard let basePath = appState.activeEndpoint?.basePath, !basePath.isEmpty else {
            return cleanRaw
        }
        if cleanRaw == basePath || cleanRaw.hasPrefix("\(basePath)/") {
            return cleanRaw
        }
        return "\(basePath)\(cleanRaw)"
    }

    private var htmlEntryURL: URL? {
        guard let handle = openHandle else { return nil }
        return resolvedArtifactURL(for: handle)
    }

    private var markdownBaseOrigin: (url: URL, cookieName: String, cookieToken: String, cookiePath: String, secure: Bool)? {
        guard let handle = openHandle,
              let url = resolvedArtifactURL(for: handle) else {
            return nil
        }
        return (
            url,
            handle.cookieName,
            handle.cookieToken,
            resolvedCookiePath(for: handle),
            handle.secure ?? (url.scheme?.lowercased() == "https")
        )
    }

    private func loadArtifact() async {
        closeRemoteHandleIfNeeded()
        isLoading = true
        errorMessage = nil
        defer { isLoading = false }
        do {
            switch artifact.kind {
            case .html:
                let opened = try await appState.client.artifactOpen(id: artifact.id)
                if Task.isCancelled || isDismissed {
                    _ = try? await appState.client.artifactClose(handleId: opened.handleId)
                    return
                }
                self.openHandle = opened
            case .markdown:
                async let contentReq = appState.client.artifactGet(id: artifact.id)
                let opened = try? await appState.client.artifactOpen(id: artifact.id)
                if let opened {
                    if Task.isCancelled || isDismissed {
                        _ = try? await appState.client.artifactClose(handleId: opened.handleId)
                        return
                    }
                    self.openHandle = opened
                }
                let content = try await contentReq
                guard !Task.isCancelled && !isDismissed else { return }
                self.textContent = content.content
                self.truncated = content.truncated
            case .text:
                let content = try await appState.client.artifactGet(id: artifact.id)
                guard !Task.isCancelled && !isDismissed else { return }
                self.textContent = content.content
                self.truncated = content.truncated
            }
        } catch {
            guard !Task.isCancelled && !isDismissed else { return }
            self.errorMessage = error.localizedDescription
        }
    }

    private func cycleFontSize() {
        Haptics.selection()
        if fontSize < 14 {
            fontSize = 14
        } else if fontSize < 16 {
            fontSize = 16
        } else {
            fontSize = 12.5
        }
        showToast("字号 \(Int(fontSize)) pt")
    }

    private func showToast(_ message: String) {
        withAnimation(.easeInOut(duration: 0.16)) {
            toastMessage = message
        }
        Task {
            try? await Task.sleep(for: .seconds(1.6))
            withAnimation(.easeInOut(duration: 0.2)) {
                if toastMessage == message {
                    toastMessage = nil
                }
            }
        }
    }

    private func closeAndDismiss() {
        isDismissed = true
        closeRemoteHandleIfNeeded()
        onDismiss()
    }

    private func closeRemoteHandleIfNeeded() {
        guard let handle = openHandle else { return }
        openHandle = nil
        let client = appState.client
        Task {
            _ = try? await client.artifactClose(handleId: handle.handleId)
        }
    }
}
