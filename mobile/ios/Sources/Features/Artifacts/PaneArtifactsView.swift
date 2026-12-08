import SwiftUI

struct PaneArtifactsView: View {
    let result: ArtifactListResult?
    let isLoading: Bool
    let errorMessage: String?
    let onRefresh: () async -> Void
    let onSelect: (ArtifactMeta) -> Void

    var body: some View {
        Group {
            if isLoading && result == nil {
                VStack(spacing: 10) {
                    ProgressView()
                    Text("正在加载产物…")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if let errorMessage, result == nil {
                ContentUnavailableView {
                    Label("加载产物失败", systemImage: "exclamationmark.triangle")
                } description: {
                    Text(errorMessage)
                } actions: {
                    Button("重试") {
                        Task { await onRefresh() }
                    }
                    .buttonStyle(.bordered)
                }
            } else if let result, result.session.isEmpty && result.project.isEmpty {
                ContentUnavailableView(
                    "暂无产物",
                    systemImage: "doc.richtext",
                    description: Text("当 Agent 发布方案、报告或 HTML 原型时，会出现在这里。")
                )
            } else if let result {
                List {
                    if let errorMessage {
                        Section {
                            Label(errorMessage, systemImage: "exclamationmark.triangle")
                                .font(.caption)
                                .foregroundStyle(KumuTheme.statusPermission)
                        }
                    }

                    if !result.session.isEmpty {
                        Section {
                            ForEach(result.session) { item in
                                Button {
                                    Haptics.selection()
                                    onSelect(item)
                                } label: {
                                    ArtifactRow(item: item)
                                }
                                .buttonStyle(.plain)
                            }
                        } header: {
                            Text("本会话产物 (\(result.sessionTotal))")
                                .textCase(nil)
                        }
                    }

                    if !result.project.isEmpty {
                        Section {
                            ForEach(result.project) { item in
                                Button {
                                    Haptics.selection()
                                    onSelect(item)
                                } label: {
                                    ArtifactRow(item: item)
                                }
                                .buttonStyle(.plain)
                            }
                        } header: {
                            Text("本项目其他产物 (\(result.projectTotal))")
                                .textCase(nil)
                        }
                    }
                }
                .listStyle(.insetGrouped)
                .scrollContentBackground(.hidden)
                .refreshable {
                    await onRefresh()
                }
            }
        }
        .background(KumuTheme.background)
    }
}

private struct ArtifactRow: View {
    let item: ArtifactMeta

    private var badgeColor: Color {
        switch item.kind {
        case .markdown: return KumuTheme.accent
        case .html: return KumuTheme.statusPermission
        case .text: return .secondary
        }
    }

    var body: some View {
        HStack(spacing: 11) {
            Text(item.kind.badgeLabel)
                .font(.caption2.weight(.bold))
                .foregroundStyle(badgeColor)
                .frame(width: 36, height: 36)
                .background(badgeColor.opacity(0.14), in: RoundedRectangle(cornerRadius: 9, style: .continuous))

            VStack(alignment: .leading, spacing: 3) {
                Text(item.title)
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(.primary)
                    .lineLimit(2)

                Text(subtitle)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)

                if !item.tags.isEmpty {
                    HStack(spacing: 5) {
                        ForEach(item.tags.prefix(3), id: \.self) { tag in
                            Text("#\(tag)")
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 1.5)
                                .background(KumuTheme.secondarySurface, in: RoundedRectangle(cornerRadius: 5, style: .continuous))
                        }
                    }
                    .padding(.top, 2)
                }
            }

            Spacer(minLength: 6)

            Image(systemName: "chevron.right")
                .font(.caption2.weight(.semibold))
                .foregroundStyle(.tertiary)
        }
        .padding(.vertical, 3)
        .contentShape(Rectangle())
    }

    private var subtitle: String {
        var parts: [String] = []
        if !item.agent.isEmpty {
            parts.append(item.agent)
        }
        let formatted = formatRelativeTimestamp(item.updatedAt.isEmpty ? item.createdAt : item.updatedAt)
        if !formatted.isEmpty {
            parts.append(formatted)
        }
        return parts.joined(separator: " · ")
    }
}

private func formatRelativeTimestamp(_ iso: String) -> String {
    guard !iso.isEmpty else { return "" }
    let date = Formatters.isoFractional.date(from: iso) ?? Formatters.isoPlain.date(from: iso)
    guard let date else { return String(iso.prefix(16)) }
    return Formatters.relative.localizedString(for: date, relativeTo: Date())
}

/// Formatters are expensive to build; artifact lists rebuild rows while
/// scrolling, so share one instance per kind (main-thread only).
private enum Formatters {
    static let isoFractional: ISO8601DateFormatter = {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return formatter
    }()
    static let isoPlain: ISO8601DateFormatter = {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime]
        return formatter
    }()
    static let relative: RelativeDateTimeFormatter = {
        let formatter = RelativeDateTimeFormatter()
        formatter.locale = Locale(identifier: "zh_CN")
        formatter.unitsStyle = .short
        return formatter
    }()
}
