import SwiftUI

enum GitSubTab: String, CaseIterable, Identifiable {
    case changes
    case commits

    var id: String { rawValue }
}

struct PaneGitView: View {
    let changes: GitChangesResult?
    let commits: [GitCommit]
    let branch: String
    let isRepo: Bool
    let hasMoreCommits: Bool
    let isLoadingChanges: Bool
    let isLoadingCommits: Bool
    let errorMessage: String?
    let onRefreshChanges: () async -> Void
    let onLoadCommits: (Bool) async -> Void
    let onSelectChange: (GitChange) -> Void
    let onSelectCommit: (GitCommit) -> Void

    @State private var subTab: GitSubTab = .changes

    var body: some View {
        VStack(spacing: 0) {
            if isRepo || changes != nil {
                headerStrip
            }

            if !isRepo && changes != nil {
                ContentUnavailableView(
                    "非 Git 仓库",
                    systemImage: "arrow.triangle.branch",
                    description: Text("当前项目目录尚未初始化 Git 仓库。")
                )
            } else {
                switch subTab {
                case .changes:
                    changesBody
                case .commits:
                    commitsBody
                }
            }
        }
        .background(KumuTheme.background)
        .onChange(of: subTab) { _, next in
            if next == .commits && commits.isEmpty {
                Task { await onLoadCommits(true) }
            }
        }
    }

    private var headerStrip: some View {
        HStack(spacing: 10) {
            HStack(spacing: 5) {
                Image(systemName: "arrow.triangle.branch")
                    .font(.caption2.weight(.semibold))
                Text(branch.isEmpty ? "HEAD" : branch)
                    .font(.caption.monospaced().weight(.semibold))
                    .lineLimit(1)
            }
            .foregroundStyle(.primary)
            .padding(.horizontal, 9)
            .padding(.vertical, 5)
            .background(KumuTheme.surface, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .strokeBorder(KumuTheme.border, lineWidth: 1)
            )

            Spacer()

            Picker("Git 视图", selection: $subTab) {
                Text(changesTabTitle).tag(GitSubTab.changes)
                Text("提交").tag(GitSubTab.commits)
            }
            .pickerStyle(.segmented)
            .frame(maxWidth: 185)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
    }

    private var changesTabTitle: String {
        guard let changes, changes.totalCount > 0 else { return "变更" }
        return "变更 (\(changes.totalCount))"
    }

    @ViewBuilder
    private var changesBody: some View {
        if isLoadingChanges && changes == nil {
            VStack(spacing: 10) {
                ProgressView()
                Text("正在检查工作区变更…")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if let errorMessage, changes == nil {
            ContentUnavailableView {
                Label("加载变更失败", systemImage: "exclamationmark.triangle")
            } description: {
                Text(errorMessage)
            } actions: {
                Button("重试") {
                    Task { await onRefreshChanges() }
                }
                .buttonStyle(.bordered)
            }
        } else if let changes, changes.staged.isEmpty && changes.unstaged.isEmpty {
            ContentUnavailableView(
                "工作区干净",
                systemImage: "checkmark.circle",
                description: Text("当前分支没有未提交的改动。")
            )
        } else if let changes {
            List {
                if changes.truncated {
                    Section {
                        Label("变更文件过多，当前仅展示前 \(changes.staged.count + changes.unstaged.count) 项。", systemImage: "info.circle")
                            .font(.caption)
                            .foregroundStyle(KumuTheme.statusPermission)
                    }
                }

                if !changes.staged.isEmpty {
                    Section {
                        ForEach(changes.staged) { item in
                            Button {
                                Haptics.selection()
                                onSelectChange(item)
                            } label: {
                                GitChangeRow(change: item)
                            }
                            .buttonStyle(.plain)
                        }
                    } header: {
                        Text("已暂存 (\(changes.totalStaged))")
                            .textCase(nil)
                    }
                }

                if !changes.unstaged.isEmpty {
                    Section {
                        ForEach(changes.unstaged) { item in
                            Button {
                                Haptics.selection()
                                onSelectChange(item)
                            } label: {
                                GitChangeRow(change: item)
                            }
                            .buttonStyle(.plain)
                        }
                    } header: {
                        Text("未暂存 / 未跟踪 (\(changes.totalUnstaged))")
                            .textCase(nil)
                    }
                }
            }
            .listStyle(.insetGrouped)
            .scrollContentBackground(.hidden)
            .refreshable {
                await onRefreshChanges()
            }
        }
    }

    @ViewBuilder
    private var commitsBody: some View {
        if isLoadingCommits && commits.isEmpty {
            VStack(spacing: 10) {
                ProgressView()
                Text("正在加载提交历史…")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if commits.isEmpty {
            ContentUnavailableView(
                "暂无提交记录",
                systemImage: "clock",
                description: Text("当前分支还没有提交。")
            )
        } else {
            List {
                Section {
                    ForEach(commits) { commit in
                        Button {
                            Haptics.selection()
                            onSelectCommit(commit)
                        } label: {
                            GitCommitRow(commit: commit)
                        }
                        .buttonStyle(.plain)
                    }

                    if hasMoreCommits {
                        Button {
                            Task { await onLoadCommits(false) }
                        } label: {
                            HStack {
                                Spacer()
                                if isLoadingCommits {
                                    ProgressView().controlSize(.small)
                                } else {
                                    Text("加载更多提交")
                                        .font(.subheadline.weight(.medium))
                                        .foregroundStyle(KumuTheme.accent)
                                }
                                Spacer()
                            }
                            .padding(.vertical, 4)
                        }
                        .disabled(isLoadingCommits)
                    }
                }
            }
            .listStyle(.insetGrouped)
            .scrollContentBackground(.hidden)
            .refreshable {
                await onLoadCommits(true)
            }
        }
    }
}

private struct GitChangeRow: View {
    let change: GitChange

    private var statusColor: Color {
        switch change.status {
        case "M", "T": return KumuTheme.statusPermission
        case "A", "?": return KumuTheme.statusRunning
        case "D": return KumuTheme.statusFailed
        case "R", "C": return KumuTheme.accent
        case "U": return KumuTheme.statusFailed
        default: return .secondary
        }
    }

    var body: some View {
        HStack(spacing: 10) {
            Text(change.status)
                .font(.caption.monospaced().weight(.bold))
                .foregroundStyle(statusColor)
                .frame(width: 24, height: 24)
                .background(statusColor.opacity(0.14), in: RoundedRectangle(cornerRadius: 6, style: .continuous))

            VStack(alignment: .leading, spacing: 2) {
                Text(change.fileName)
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                Text(change.directoryPath)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.head)
            }

            Spacer(minLength: 6)

            Image(systemName: "chevron.right")
                .font(.caption2.weight(.semibold))
                .foregroundStyle(.tertiary)
        }
        .padding(.vertical, 2)
        .contentShape(Rectangle())
    }
}

private struct GitCommitRow: View {
    let commit: GitCommit

    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 4) {
                Text(commit.subject)
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(.primary)
                    .lineLimit(2)

                if !commit.refs.isEmpty {
                    HStack(spacing: 4) {
                        ForEach(commit.refs.prefix(3), id: \.self) { ref in
                            Text(ref)
                                .font(.caption2.monospaced().weight(.semibold))
                                .foregroundStyle(KumuTheme.accent)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 1.5)
                                .background(KumuTheme.accent.opacity(0.14), in: RoundedRectangle(cornerRadius: 5, style: .continuous))
                        }
                    }
                }

                Text("\(commit.short) · \(commit.author) · \(commit.date)")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }

            Spacer(minLength: 6)

            Image(systemName: "chevron.right")
                .font(.caption2.weight(.semibold))
                .foregroundStyle(.tertiary)
        }
        .padding(.vertical, 3)
        .contentShape(Rectangle())
    }
}
