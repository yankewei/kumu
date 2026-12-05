import SwiftUI

struct InboxView: View {
    @Bindable var appState: AppState
    @State private var path: [PaneSummary] = []
    @State private var agentsExpanded = true

    private var agentPanes: [PaneSummary] {
        appState.sortedPanes.filter(\.isAgent)
    }

    /// Group panes under their project in the same order desktop Kumu shows projects.
    private var projectGroups: [(project: ProjectSummary, panes: [PaneSummary])] {
        let panesByProject = Dictionary(grouping: appState.panes, by: \.project)
        var groups: [(project: ProjectSummary, panes: [PaneSummary])] = appState.projects.map { project in
            let panes = (panesByProject[project.id] ?? []).sorted { $0.id < $1.id }
            return (project, panes)
        }
        // Include any pane whose project was not in `project.list` yet.
        let knownIds = Set(appState.projects.map(\.id))
        let orphanByProject = Dictionary(
            grouping: appState.panes.filter { !knownIds.contains($0.project) },
            by: \.project
        )
        for (projectId, panes) in orphanByProject.sorted(by: { $0.key < $1.key }) {
            if let first = panes.first {
                let synthetic = ProjectSummary(
                    id: projectId,
                    name: first.projectName,
                    path: first.projectPath ?? first.cwd,
                    selected: first.selected
                )
                groups.append((synthetic, panes.sorted { $0.id < $1.id }))
            }
        }
        return groups
    }

    var body: some View {
        NavigationStack(path: $path) {
            List {
                if let error = appState.lastError {
                    Section {
                        Label(error, systemImage: "wifi.exclamationmark")
                            .foregroundStyle(.orange)
                            .font(.footnote)
                    }
                }

                // Section 1: Global Agent Status (mirrors desktop sidebar's Agent 状态)
                if !agentPanes.isEmpty {
                    Section {
                        if agentsExpanded {
                            ForEach(agentPanes) { pane in
                                NavigationLink(value: pane) {
                                    AgentRow(pane: pane)
                                }
                            }
                        }
                    } header: {
                        Button {
                            withAnimation(.easeInOut(duration: 0.18)) {
                                agentsExpanded.toggle()
                            }
                        } label: {
                            HStack(spacing: 6) {
                                Text("Agent 状态")
                                    .font(.footnote.weight(.semibold))
                                    .foregroundStyle(.secondary)
                                Text("\(agentPanes.count)")
                                    .font(.caption.monospacedDigit())
                                    .foregroundStyle(.tertiary)
                                Spacer()
                                Image(systemName: agentsExpanded ? "chevron.down" : "chevron.right")
                                    .font(.caption2.weight(.semibold))
                                    .foregroundStyle(.tertiary)
                            }
                            .textCase(nil)
                        }
                        .buttonStyle(.plain)
                    }
                }

                // Section 2: Projects (mirrors desktop sidebar's 项目 list + per-project new terminal)
                if projectGroups.isEmpty && agentPanes.isEmpty {
                    ContentUnavailableView(
                        "暂无终端",
                        systemImage: "terminal",
                        description: Text("点右上角 + 新建一个终端，或在桌面端 Kumu 打开项目。")
                    )
                } else {
                    ForEach(projectGroups, id: \.project.id) { group in
                        Section {
                            if group.panes.isEmpty {
                                Button {
                                    openNewTerminal(projectId: group.project.id)
                                } label: {
                                    Label("新建终端", systemImage: "plus.circle")
                                        .font(.subheadline)
                                        .foregroundStyle(.secondary)
                                }
                                .disabled(appState.isCreatingTerminal)
                            } else {
                                ForEach(group.panes) { pane in
                                    NavigationLink(value: pane) {
                                        ProjectPaneRow(pane: pane)
                                    }
                                }
                            }
                        } header: {
                            HStack(spacing: 6) {
                                Image(systemName: "folder")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                Text(group.project.name)
                                    .font(.footnote.weight(.semibold))
                                    .foregroundStyle(.primary)
                                    .lineLimit(1)
                                    .truncationMode(.tail)
                                Spacer()
                                Button {
                                    openNewTerminal(projectId: group.project.id)
                                } label: {
                                    Image(systemName: "plus")
                                        .font(.caption.weight(.semibold))
                                        .foregroundStyle(.secondary)
                                        .padding(4)
                                }
                                .buttonStyle(.plain)
                                .disabled(appState.isCreatingTerminal)
                                .accessibilityLabel("在 \(group.project.name) 中新建终端")
                            }
                            .textCase(nil)
                        }
                    }
                }
            }
            .listStyle(.insetGrouped)
            .refreshable {
                await appState.refreshPanes()
            }
            .navigationTitle("Kumu")
            .navigationBarTitleDisplayMode(.large)
            .navigationDestination(for: PaneSummary.self) { pane in
                TerminalPaneView(appState: appState, initialPane: pane)
            }
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Button {
                        Task { await appState.disconnect() }
                    } label: {
                        Image(systemName: "rectangle.portrait.and.arrow.right")
                    }
                    .accessibilityLabel("断开连接")
                }
                ToolbarItem(placement: .topBarTrailing) {
                    newTerminalMenu
                }
            }
        }
    }

    @ViewBuilder
    private var newTerminalMenu: some View {
        if appState.projects.count > 1 {
            Menu {
                ForEach(appState.projects) { project in
                    Button {
                        openNewTerminal(projectId: project.id)
                    } label: {
                        Label(
                            project.selected ? "\(project.name)（当前）" : project.name,
                            systemImage: "terminal"
                        )
                    }
                }
            } label: {
                Image(systemName: "plus")
            }
            .disabled(appState.isCreatingTerminal)
        } else {
            Button {
                openNewTerminal(projectId: appState.projects.first?.id)
            } label: {
                Image(systemName: "plus")
            }
            .disabled(appState.isCreatingTerminal)
        }
    }

    private func openNewTerminal(projectId: Int64?) {
        Task {
            if let created = await appState.createTerminal(projectId: projectId) {
                path.append(created)
            }
        }
    }
}

private struct AgentRow: View {
    let pane: PaneSummary

    var body: some View {
        HStack(spacing: 10) {
            StatusDot(pane: pane)

            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(pane.displayTitle)
                        .font(.subheadline.weight(.medium))
                        .lineLimit(1)
                        .truncationMode(.tail)
                    if pane.unread {
                        Circle()
                            .fill(.blue)
                            .frame(width: 6, height: 6)
                    }
                }

                Text(subtitle)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }

            Spacer(minLength: 8)

            StatusBadge(pane: pane)
        }
        .padding(.vertical, 2)
    }

    private var subtitle: String {
        var parts = [pane.projectName]
        if let tab = pane.tabName, !tab.isEmpty {
            parts.append(tab)
        }
        if let agent = pane.agent, !agent.isEmpty {
            parts.append(agent)
        }
        return parts.joined(separator: " · ")
    }
}

private struct ProjectPaneRow: View {
    let pane: PaneSummary

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: pane.isAgent ? "sparkles" : "terminal")
                .font(.caption)
                .foregroundStyle(pane.isAgent ? .blue : .secondary)
                .frame(width: 16)

            VStack(alignment: .leading, spacing: 3) {
                Text(pane.displayTitle)
                    .font(.subheadline.weight(.medium))
                    .lineLimit(1)
                    .truncationMode(.tail)

                Text(subtitle)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }

            Spacer(minLength: 8)

            if pane.isAgent {
                StatusBadge(pane: pane)
            } else if pane.exited {
                Text("已退出")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(.vertical, 2)
    }

    private var subtitle: String {
        var parts: [String] = []
        if let tab = pane.tabName, !tab.isEmpty {
            parts.append(tab)
        }
        if let agent = pane.agent, !agent.isEmpty {
            parts.append(agent)
        } else if !pane.command.isEmpty {
            parts.append(pane.command)
        }
        return parts.joined(separator: " · ")
    }
}

private struct StatusDot: View {
    let pane: PaneSummary

    var body: some View {
        Circle()
            .fill(statusColor(for: pane))
            .frame(width: 8, height: 8)
    }
}

private struct StatusBadge: View {
    let pane: PaneSummary

    var body: some View {
        let color = statusColor(for: pane)
        Text(pane.statusLabel)
            .font(.caption2.weight(.semibold))
            .foregroundStyle(color)
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .background(color.opacity(0.14), in: Capsule())
            .fixedSize()
    }
}

private func statusColor(for pane: PaneSummary) -> Color {
    if pane.exited { return .gray }
    switch pane.state {
    case "waiting":
        return pane.attention == "permission" ? .orange : .yellow
    case "failed":
        return .red
    case "running":
        return .green
    case "completed":
        return .blue
    default:
        return .secondary
    }
}
