import SwiftUI

private enum InboxFilter: String, CaseIterable, Identifiable {
    case all
    case attention
    case running

    var id: String { rawValue }

    var title: String {
        switch self {
        case .all: return "全部"
        case .attention: return "待处理"
        case .running: return "运行中"
        }
    }
}

struct InboxView: View {
    @Bindable var appState: AppState
    @State private var path: [PaneSummary] = []
    @State private var agentsExpanded = true
    @State private var collapsedProjects: Set<Int64> = []
    @State private var filter: InboxFilter = .all
    @State private var searchText = ""
    @State private var showSettings = false

    private var trimmedQuery: String {
        searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    }

    private func matchesSearch(_ pane: PaneSummary) -> Bool {
        guard !trimmedQuery.isEmpty else { return true }
        if pane.displayTitle.lowercased().contains(trimmedQuery) { return true }
        if pane.projectName.lowercased().contains(trimmedQuery) { return true }
        if let agent = pane.agent, agent.lowercased().contains(trimmedQuery) { return true }
        if let tab = pane.tabName, tab.lowercased().contains(trimmedQuery) { return true }
        if pane.command.lowercased().contains(trimmedQuery) { return true }
        return false
    }

    private func matchesFilter(_ pane: PaneSummary) -> Bool {
        switch filter {
        case .all:
            return true
        case .attention:
            return pane.needsAttention
        case .running:
            return !pane.exited && pane.state == "running"
        }
    }

    private var allAgentPanes: [PaneSummary] {
        appState.sortedPanes.filter(\.isAgent)
    }

    private var filteredAgentPanes: [PaneSummary] {
        allAgentPanes.filter { matchesFilter($0) && matchesSearch($0) }
    }

    private var attentionCount: Int {
        allAgentPanes.filter(\.needsAttention).count
    }

    private var runningCount: Int {
        allAgentPanes.filter { !$0.exited && $0.state == "running" }.count
    }

    /// Group panes under their project in the same order desktop Kumu shows projects.
    private var projectGroups: [(project: ProjectSummary, panes: [PaneSummary])] {
        let visiblePanes = appState.panes.filter { matchesFilter($0) && matchesSearch($0) }
        let panesByProject = Dictionary(grouping: visiblePanes, by: \.project)

        var groups: [(project: ProjectSummary, panes: [PaneSummary])] = []
        for project in appState.projects {
            let panes = (panesByProject[project.id] ?? []).sorted { $0.id < $1.id }
            let projectNameMatches = trimmedQuery.isEmpty || project.name.lowercased().contains(trimmedQuery)
            if filter == .all && projectNameMatches {
                groups.append((project, panes))
            } else if !panes.isEmpty {
                groups.append((project, panes))
            }
        }

        // Include any pane whose project was not in `project.list` yet.
        let knownIds = Set(appState.projects.map(\.id))
        let orphanByProject = Dictionary(
            grouping: visiblePanes.filter { !knownIds.contains($0.project) },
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
                if !appState.isConnected {
                    reconnectBannerSection
                } else if let error = appState.lastError {
                    Section {
                        Label(error, systemImage: "wifi.exclamationmark")
                            .foregroundStyle(KumuTheme.statusPermission)
                            .font(.footnote)
                    }
                }

                if !allAgentPanes.isEmpty {
                    filterStripSection
                }

                // Section 1: Global Agent Status (mirrors desktop sidebar's Agent 状态)
                if !filteredAgentPanes.isEmpty {
                    Section {
                        if agentsExpanded {
                            ForEach(filteredAgentPanes) { pane in
                                NavigationLink(value: pane) {
                                    AgentRow(pane: pane)
                                }
                                .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                                    if !pane.exited {
                                        Button(role: .destructive) {
                                            Task { await appState.sendQuickKey(paneId: pane.id, key: "ctrl-c") }
                                        } label: {
                                            Label("中断", systemImage: "stop.fill")
                                        }
                                        if pane.isWaiting {
                                            Button {
                                                Task { await appState.sendQuickKey(paneId: pane.id, key: "escape") }
                                            } label: {
                                                Label("Esc", systemImage: "escape")
                                            }
                                            .tint(.gray)
                                        }
                                    }
                                }
                                .swipeActions(edge: .leading, allowsFullSwipe: true) {
                                    if pane.isWaiting && pane.attention == "permission" {
                                        Button {
                                            Task { await appState.sendQuickText(paneId: pane.id, text: "y", enter: true) }
                                        } label: {
                                            Label("允许", systemImage: "checkmark")
                                        }
                                        .tint(KumuTheme.statusRunning)
                                    }
                                }
                            }
                        }
                    } header: {
                        Button {
                            Haptics.selection()
                            withAnimation(.easeInOut(duration: 0.16)) {
                                agentsExpanded.toggle()
                            }
                        } label: {
                            HStack(spacing: 6) {
                                Text("Agent 状态")
                                    .font(.footnote.weight(.semibold))
                                    .foregroundStyle(.secondary)
                                Text("\(filteredAgentPanes.count)")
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
                if projectGroups.isEmpty && filteredAgentPanes.isEmpty {
                    emptyStateView
                } else {
                    ForEach(projectGroups, id: \.project.id) { group in
                        let isCollapsed = collapsedProjects.contains(group.project.id)
                        Section {
                            if !isCollapsed {
                                if group.panes.isEmpty {
                                    Button {
                                        openNewTerminal(projectId: group.project.id)
                                    } label: {
                                        Label("新建终端", systemImage: "plus.circle")
                                            .font(.subheadline)
                                            .foregroundStyle(.secondary)
                                    }
                                    .disabled(appState.isCreatingTerminal || !appState.isConnected)
                                } else {
                                    ForEach(group.panes) { pane in
                                        NavigationLink(value: pane) {
                                            ProjectPaneRow(pane: pane)
                                        }
                                        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                                            if !pane.exited {
                                                Button(role: .destructive) {
                                                    Task { await appState.sendQuickKey(paneId: pane.id, key: "ctrl-c") }
                                                } label: {
                                                    Label("中断", systemImage: "stop.fill")
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        } header: {
                            HStack(spacing: 6) {
                                Button {
                                    Haptics.selection()
                                    withAnimation(.easeInOut(duration: 0.16)) {
                                        if isCollapsed {
                                            collapsedProjects.remove(group.project.id)
                                        } else {
                                            collapsedProjects.insert(group.project.id)
                                        }
                                    }
                                } label: {
                                    HStack(spacing: 6) {
                                        Image(systemName: isCollapsed ? "chevron.right" : "chevron.down")
                                            .font(.caption2.weight(.semibold))
                                            .foregroundStyle(.tertiary)
                                            .frame(width: 10)
                                        Image(systemName: "folder")
                                            .font(.caption)
                                            .foregroundStyle(group.project.selected ? KumuTheme.accent : .secondary)
                                        Text(group.project.name)
                                            .font(.footnote.weight(.semibold))
                                            .foregroundStyle(.primary)
                                            .lineLimit(1)
                                            .truncationMode(.tail)
                                        if group.project.selected {
                                            Text("当前")
                                                .font(.caption2.weight(.medium))
                                                .foregroundStyle(KumuTheme.accent)
                                                .padding(.horizontal, 5)
                                                .padding(.vertical, 1)
                                                .background(KumuTheme.accent.opacity(0.14), in: Capsule())
                                        }
                                        if isCollapsed && !group.panes.isEmpty {
                                            Text("\(group.panes.count)")
                                                .font(.caption2.monospacedDigit())
                                                .foregroundStyle(.tertiary)
                                        }
                                    }
                                }
                                .buttonStyle(.plain)

                                Spacer()

                                Button {
                                    openNewTerminal(projectId: group.project.id)
                                } label: {
                                    Image(systemName: "plus")
                                        .font(.caption.weight(.semibold))
                                        .foregroundStyle(.secondary)
                                        .padding(6)
                                }
                                .buttonStyle(.plain)
                                .disabled(appState.isCreatingTerminal || !appState.isConnected)
                                .accessibilityLabel("在 \(group.project.name) 中新建终端")
                            }
                            .textCase(nil)
                        }
                    }
                }
            }
            .listStyle(.insetGrouped)
            .scrollContentBackground(.hidden)
            .background(KumuTheme.background)
            .searchable(text: $searchText, placement: .navigationBarDrawer(displayMode: .automatic), prompt: "搜索项目、终端或 Agent")
            .refreshable {
                if appState.isConnected {
                    await appState.refreshPanes()
                } else {
                    await appState.reconnectNow()
                }
            }
            .navigationTitle("Kumu")
            .navigationBarTitleDisplayMode(.large)
            .navigationDestination(for: PaneSummary.self) { pane in
                TerminalPaneView(appState: appState, initialPane: pane)
            }
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    hostStatusPill
                }
                ToolbarItem(placement: .topBarTrailing) {
                    newTerminalMenu
                }
            }
            .sheet(isPresented: $showSettings) {
                SettingsSheet(appState: appState)
            }
        }
    }

    private var hostStatusPill: some View {
        Button {
            Haptics.lightTap()
            showSettings = true
        } label: {
            HStack(spacing: 6) {
                Circle()
                    .fill(appState.isConnected ? KumuTheme.statusRunning : KumuTheme.statusPermission)
                    .frame(width: 7, height: 7)
                Text(hostDisplayName)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                    .frame(maxWidth: 140, alignment: .leading)
                Image(systemName: "chevron.down")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(.tertiary)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .background(KumuTheme.secondarySurface, in: Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("连接状态与设置")
    }

    private var hostDisplayName: String {
        if let name = appState.hostInfo?.name, !name.isEmpty {
            return name
        }
        if !appState.lastHostName.isEmpty {
            return appState.lastHostName
        }
        return appState.host
    }

    private var reconnectBannerSection: some View {
        Section {
            Button {
                Haptics.lightTap()
                Task { await appState.reconnectNow() }
            } label: {
                HStack(spacing: 10) {
                    if appState.isReconnecting {
                        ProgressView()
                            .controlSize(.small)
                    } else {
                        Image(systemName: "wifi.slash")
                            .foregroundStyle(KumuTheme.statusPermission)
                    }
                    VStack(alignment: .leading, spacing: 2) {
                        Text(appState.isReconnecting ? "正在重新连接桌面端…" : "与桌面端断开连接")
                            .font(.subheadline.weight(.medium))
                            .foregroundStyle(.primary)
                        Text(appState.lastError ?? "轻点重试，或检查桌面端 Kumu 是否仍在运行")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                    }
                    Spacer()
                    if !appState.isReconnecting {
                        Text("重连")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(KumuTheme.accent)
                    }
                }
                .padding(.vertical, 2)
            }
            .disabled(appState.isReconnecting)
        }
    }

    private var filterStripSection: some View {
        Section {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    filterChip(.all, count: appState.panes.count)
                    filterChip(.attention, count: attentionCount, highlightColor: KumuTheme.statusPermission)
                    filterChip(.running, count: runningCount, highlightColor: KumuTheme.statusRunning)
                }
                .padding(.vertical, 2)
            }
            .listRowInsets(EdgeInsets(top: 4, leading: 12, bottom: 4, trailing: 12))
            .listRowBackground(Color.clear)
        }
    }

    private func filterChip(_ item: InboxFilter, count: Int, highlightColor: Color? = nil) -> some View {
        let isSelected = filter == item
        let activeColor = highlightColor ?? KumuTheme.accent
        return Button {
            Haptics.selection()
            withAnimation(.easeInOut(duration: 0.15)) {
                filter = item
            }
        } label: {
            HStack(spacing: 5) {
                Text(item.title)
                    .font(.caption.weight(.semibold))
                if count > 0 {
                    Text("\(count)")
                        .font(.caption2.monospacedDigit().weight(.semibold))
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(
                            isSelected ? Color.white.opacity(0.24) : activeColor.opacity(0.14),
                            in: Capsule()
                        )
                }
            }
            .foregroundStyle(isSelected ? Color.white : (count > 0 && highlightColor != nil ? activeColor : Color.primary))
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
            .background(
                isSelected ? activeColor : KumuTheme.surface,
                in: Capsule()
            )
            .overlay(
                Capsule()
                    .strokeBorder(isSelected ? Color.clear : KumuTheme.border, lineWidth: 1)
            )
        }
        .buttonStyle(.plain)
    }

    @ViewBuilder
    private var emptyStateView: some View {
        if filter != .all || !trimmedQuery.isEmpty {
            ContentUnavailableView {
                Label("没有匹配的终端", systemImage: "line.3.horizontal.decrease.circle")
            } description: {
                Text("尝试清除筛选条件或搜索关键词。")
            } actions: {
                Button("显示全部") {
                    filter = .all
                    searchText = ""
                }
                .buttonStyle(.bordered)
            }
            .listRowBackground(Color.clear)
        } else {
            ContentUnavailableView(
                "暂无终端",
                systemImage: "terminal",
                description: Text("点右上角 + 新建一个终端，或在桌面端 Kumu 打开项目。")
            )
            .listRowBackground(Color.clear)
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
                    .fontWeight(.semibold)
            }
            .disabled(appState.isCreatingTerminal || !appState.isConnected)
        } else {
            Button {
                openNewTerminal(projectId: appState.projects.first?.id)
            } label: {
                Image(systemName: "plus")
                    .fontWeight(.semibold)
            }
            .disabled(appState.isCreatingTerminal || !appState.isConnected)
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
                            .fill(KumuTheme.accent)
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
        .padding(.vertical, 3)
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
            if pane.isAgent {
                StatusDot(pane: pane, size: 7)
            } else {
                Image(systemName: "terminal")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .frame(width: 15)
            }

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
        .padding(.vertical, 3)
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
