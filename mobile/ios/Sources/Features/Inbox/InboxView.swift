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
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.colorScheme) private var colorScheme

    @State private var path: [PaneSummary] = []
    @State private var collapsedProjects: Set<Int64> = []
    @State private var filter: InboxFilter = .all
    @State private var searchText = ""
    @State private var showSettings = false
    @State private var projectPendingRemoval: ProjectSummary?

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

    /// Group the panes that are not pinned in "需要你" under their project, in
    /// the same order desktop Kumu shows projects.
    private func projectGroups(for panes: [PaneSummary]) -> [(project: ProjectSummary, panes: [PaneSummary])] {
        let panesByProject = Dictionary(grouping: panes, by: \.project)

        var groups: [(project: ProjectSummary, panes: [PaneSummary])] = []
        for project in appState.projects {
            let projectPanes = (panesByProject[project.id] ?? []).sorted { $0.id < $1.id }
            let projectNameMatches = trimmedQuery.isEmpty || project.name.lowercased().contains(trimmedQuery)
            if filter == .all && projectNameMatches {
                groups.append((project, projectPanes))
            } else if !projectPanes.isEmpty {
                groups.append((project, projectPanes))
            }
        }

        // Include any pane whose project was not in `project.list` yet.
        let knownIds = Set(appState.projects.map(\.id))
        let orphanByProject = Dictionary(
            grouping: panes.filter { !knownIds.contains($0.project) },
            by: \.project
        )
        for (projectId, projectPanes) in orphanByProject.sorted(by: { $0.key < $1.key }) {
            if let first = projectPanes.first {
                let synthetic = ProjectSummary(
                    id: projectId,
                    name: first.projectName,
                    path: first.projectPath ?? first.cwd,
                    selected: first.selected
                )
                groups.append((synthetic, projectPanes.sorted { $0.id < $1.id }))
            }
        }
        return groups
    }

    var body: some View {
        // Derived once per render: `sortedPanes` is sorted by AppState on change,
        // so typing in search no longer re-sorts the whole list per keystroke.
        let sorted = appState.sortedPanes
        let visible = sorted.filter { matchesFilter($0) && matchesSearch($0) }
        let attentionPanes = visible.filter(\.needsAttention)
        let attentionIds = Set(attentionPanes.map(\.id))
        let groupedPanes = visible.filter { !attentionIds.contains($0.id) }
        let groups = projectGroups(for: groupedPanes)
        let attentionCount = sorted.filter { $0.isAgent && $0.needsAttention }.count
        let runningCount = sorted.filter { $0.isAgent && !$0.exited && $0.state == "running" }.count

        NavigationStack(path: $path) {
            List {
                if appState.shouldShowDisconnectedBanner {
                    reconnectBannerSection
                } else if let error = appState.lastError {
                    errorSection(error)
                }

                if !sorted.isEmpty {
                    filterStripSection(
                        total: sorted.count,
                        attention: attentionCount,
                        running: runningCount
                    )
                }

                // Pinned: everything that is blocked on the user, across projects.
                if !attentionPanes.isEmpty {
                    Section {
                        ForEach(attentionPanes) { pane in
                            InboxPaneRow(
                                pane: pane,
                                prominent: true,
                                onOpen: { open(pane) },
                                onApprove: pane.attention == "permission"
                                    ? { respond(pane, text: "y") }
                                    : nil,
                                onDeny: pane.attention == "permission"
                                    ? { respond(pane, text: "n") }
                                    : nil
                            )
                            .listRowInsets(EdgeInsets(top: 4, leading: 16, bottom: 4, trailing: 16))
                            .listRowBackground(Color.clear)
                            .listRowSeparator(.hidden)
                            .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                                if !pane.exited {
                                    Button(role: .destructive) {
                                        close(pane)
                                    } label: {
                                        Label("删除", systemImage: "trash")
                                    }
                                    Button {
                                        Task { await appState.sendQuickKey(paneId: pane.id, key: "escape") }
                                    } label: {
                                        Label("Esc", systemImage: "escape")
                                    }
                                    .tint(.gray)
                                }
                            }
                        }
                    } header: {
                        attentionHeader(count: attentionPanes.count)
                    }
                }

                // Everything else, grouped by project.
                if groups.isEmpty && attentionPanes.isEmpty {
                    emptyStateView
                } else {
                    ForEach(groups, id: \.project.id) { group in
                        let isCollapsed = collapsedProjects.contains(group.project.id)
                        Section {
                            if !isCollapsed {
                                if group.panes.isEmpty {
                                    newTerminalRow(projectId: group.project.id)
                                } else {
                                    ForEach(group.panes) { pane in
                                        InboxPaneRow(
                                            pane: pane,
                                            prominent: false,
                                            onOpen: { open(pane) },
                                            onApprove: nil,
                                            onDeny: nil
                                        )
                                        .listRowInsets(EdgeInsets(top: 4, leading: 16, bottom: 4, trailing: 16))
                                        .listRowBackground(Color.clear)
                                        .listRowSeparator(.hidden)
                                        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                                            Button(role: .destructive) {
                                                close(pane)
                                            } label: {
                                                Label("删除", systemImage: "trash")
                                            }
                                        }
                                    }
                                }
                            }
                        } header: {
                            projectHeader(group.project, isCollapsed: isCollapsed, count: group.panes.count)
                        }
                    }
                }
            }
            .listStyle(.plain)
            .listSectionSpacing(10)
            .scrollContentBackground(.hidden)
            .background(KumuTheme.background)
            .searchable(text: $searchText, placement: .navigationBarDrawer(displayMode: .automatic), prompt: "搜索项目、终端或 Agent")
            .refreshable {
                if appState.isConnected {
                    await appState.refreshPanes(forceProjects: true)
                } else {
                    await appState.reconnectNow()
                }
            }
            .navigationTitle("会话")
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
            .confirmationDialog(
                "移除项目？",
                isPresented: Binding(
                    get: { projectPendingRemoval != nil },
                    set: { if !$0 { projectPendingRemoval = nil } }
                ),
                titleVisibility: .visible,
                presenting: projectPendingRemoval
            ) { project in
                Button("移除", role: .destructive) {
                    removeProject(project)
                }
                Button("取消", role: .cancel) {}
            } message: { project in
                Text("「\(project.name)」及其 worktree 关联的终端将被关闭并从列表移除，磁盘上的文件不会被删除。")
            }
            .onChange(of: appState.pendingDeepLinkPaneId) { _, _ in
                consumeDeepLink()
            }
            .onChange(of: appState.panes) { _, _ in
                consumeDeepLink()
            }
            .task {
                consumeDeepLink()
                #if DEBUG
                applyPreviewHooksIfNeeded()
                #endif
            }
        }
    }

    #if DEBUG
    /// Screenshot hooks for local UI verification (`KUMU_UI_PREVIEW`):
    /// `inbox-settings` opens the settings sheet; `terminal` pushes the
    /// first attention pane. Inert in release builds.
    private func applyPreviewHooksIfNeeded() {
        switch ProcessInfo.processInfo.environment["KUMU_UI_PREVIEW"] ?? "" {
        case "inbox-settings":
            showSettings = true
        case "terminal":
            if let pane = appState.sortedPanes.first(where: \.needsAttention) ?? appState.sortedPanes.first {
                path = [pane]
            }
        default:
            break
        }
    }
    #endif

    /// Notification taps arrive before (or without) the inbox list, so keep the
    /// requested pane until its data lands, then replace the stack with it.
    private func consumeDeepLink() {
        guard let paneId = appState.pendingDeepLinkPaneId,
              let pane = appState.panes.first(where: { $0.id == paneId }) else {
            return
        }
        appState.pendingDeepLinkPaneId = nil
        guard path.last?.id != pane.id else { return }
        Haptics.selection()
        path = [pane]
    }

    @ViewBuilder
    private var hostStatusPill: some View {
        let label = HStack(spacing: 6) {
            Circle()
                .fill(appState.isConnected ? KumuTheme.statusRunning : KumuTheme.statusPermission)
                .frame(width: 7, height: 7)
            Text(hostDisplayName)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(Color(uiColor: .label))
                .lineLimit(1)
                .truncationMode(.tail)
            Image(systemName: "chevron.down")
                .font(.system(size: 10, weight: .semibold))
                .foregroundStyle(Color(uiColor: .secondaryLabel))
        }

        if #available(iOS 26.0, *) {
            Button {
                Haptics.lightTap()
                showSettings = true
            } label: {
                label
                    .padding(.horizontal, 4)
            }
            .tint(.primary)
            .accessibilityLabel("连接状态与设置")
        } else {
            Button {
                Haptics.lightTap()
                showSettings = true
            } label: {
                label
                    .padding(.horizontal, 11)
                    .padding(.vertical, 6)
                    .background(KumuTheme.surface, in: Capsule())
                    .overlay(
                        Capsule()
                            .strokeBorder(KumuTheme.border, lineWidth: 1)
                    )
                    .shadow(color: KumuTheme.cardShadow, radius: 6, y: 2)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("连接状态与设置")
        }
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
                HStack(spacing: 12) {
                    KumuIconBadge(
                        systemName: "wifi.slash",
                        tint: KumuTheme.statusPermission,
                        size: 38
                    )

                    VStack(alignment: .leading, spacing: 2) {
                        Text(appState.isReconnecting ? "正在重新连接桌面端…" : "与桌面端断开连接")
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(.primary)
                        Text(appState.lastError ?? "轻点重试，或检查桌面端 Kumu 是否仍在运行")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                            .fixedSize(horizontal: false, vertical: true)
                    }

                    Spacer(minLength: 8)

                    if appState.isReconnecting {
                        ProgressView()
                            .controlSize(.small)
                    } else {
                        Text("重连")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(KumuTheme.ctaForeground(for: colorScheme))
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .background(Capsule().fill(KumuTheme.accent))
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(appState.isReconnecting)
            .padding(14)
            .kumuCard(cornerRadius: 16, shadowRadius: 6, shadowY: 2)
            .listRowInsets(EdgeInsets(top: 4, leading: 16, bottom: 4, trailing: 16))
            .listRowBackground(Color.clear)
            .listRowSeparator(.hidden)
        }
    }

    private func errorSection(_ error: String) -> some View {
        Section {
            HStack(alignment: .top, spacing: 10) {
                Image(systemName: "exclamationmark.triangle.fill")
                    .font(.subheadline)
                    .foregroundStyle(KumuTheme.statusPermission)
                    .padding(.top, 1)

                Text(error)
                    .font(.footnote)
                    .foregroundStyle(KumuTheme.statusPermission)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)

                Button {
                    Haptics.lightTap()
                    appState.lastError = nil
                } label: {
                    Image(systemName: "xmark")
                        .font(.caption2.weight(.bold))
                        .foregroundStyle(KumuTheme.statusPermission.opacity(0.75))
                        .frame(width: 24, height: 24)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("关闭错误提示")
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 12)
            .background(
                KumuTheme.statusPermission.opacity(0.1),
                in: RoundedRectangle(cornerRadius: 14, style: .continuous)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .strokeBorder(KumuTheme.statusPermission.opacity(0.24), lineWidth: 1)
            )
            .listRowInsets(EdgeInsets(top: 4, leading: 16, bottom: 2, trailing: 16))
            .listRowBackground(Color.clear)
            .listRowSeparator(.hidden)
        }
    }

    private func filterStripSection(total: Int, attention: Int, running: Int) -> some View {
        Section {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    filterChip(.all, count: total)
                    filterChip(.attention, count: attention, highlightColor: KumuTheme.statusPermission)
                    filterChip(.running, count: running, highlightColor: KumuTheme.statusRunning)
                }
                .padding(.vertical, 4)
            }
            .scrollClipDisabled()
            .listRowInsets(EdgeInsets(top: 2, leading: 16, bottom: 2, trailing: 16))
            .listRowBackground(Color.clear)
            .listRowSeparator(.hidden)
        }
    }

    private func filterChip(_ item: InboxFilter, count: Int, highlightColor: Color? = nil) -> some View {
        let isSelected = filter == item
        let activeColor = highlightColor ?? KumuTheme.accent
        return Button {
            Haptics.selection()
            if reduceMotion {
                filter = item
            } else {
                withAnimation(.easeInOut(duration: 0.15)) {
                    filter = item
                }
            }
        } label: {
            HStack(spacing: 6) {
                Text(item.title)
                    .font(.subheadline.weight(.semibold))
                if count > 0 {
                    Text("\(count)")
                        .font(.caption2.monospacedDigit().weight(.bold))
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1.5)
                        .background(
                            isSelected ? Color.white.opacity(0.26) : activeColor.opacity(0.14),
                            in: Capsule()
                        )
                }
            }
            .foregroundStyle(
                isSelected
                    ? KumuTheme.ctaForeground(for: colorScheme)
                    : (count > 0 && highlightColor != nil ? activeColor : Color.primary)
            )
            .padding(.horizontal, 14)
            .frame(minHeight: 34)
            .background(
                isSelected ? activeColor : KumuTheme.surface,
                in: Capsule()
            )
            .overlay(
                Capsule()
                    .strokeBorder(isSelected ? Color.clear : KumuTheme.border, lineWidth: 1)
            )
            .shadow(
                color: isSelected ? activeColor.opacity(0.28) : .clear,
                radius: 7,
                y: 3
            )
        }
        .buttonStyle(.plain)
    }

    private func attentionHeader(count: Int) -> some View {
        HStack(spacing: 8) {
            Circle()
                .fill(KumuTheme.statusPermission)
                .frame(width: 8, height: 8)
            Text("需要你")
                .font(.subheadline.weight(.bold))
                .foregroundStyle(Color(uiColor: .label))
            Text("\(count)")
                .font(.caption2.monospacedDigit().weight(.bold))
                .foregroundStyle(KumuTheme.statusPermission)
                .padding(.horizontal, 7)
                .padding(.vertical, 2)
                .background(KumuTheme.statusPermission.opacity(0.14), in: Capsule())
            Spacer()
            Text("可直接在卡片上处理")
                .font(.caption2)
                .foregroundStyle(Color(uiColor: .secondaryLabel))
        }
        .listRowInsets(EdgeInsets(top: 6, leading: 16, bottom: 4, trailing: 16))
        .textCase(nil)
    }

    private func newTerminalRow(projectId: Int64) -> some View {
        Button {
            openNewTerminal(projectId: projectId)
        } label: {
            HStack(spacing: 10) {
                Image(systemName: "plus.circle.fill")
                    .font(.system(size: 18, weight: .medium))
                    .foregroundStyle(Color(uiColor: .tertiaryLabel))
                Text("暂无终端，轻点新建")
                    .font(.footnote.weight(.medium))
                    .foregroundStyle(Color(uiColor: .secondaryLabel))
                Spacer()
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 12)
            .background(
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .fill(KumuTheme.secondarySurface.opacity(0.45))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .strokeBorder(
                        KumuTheme.border,
                        style: StrokeStyle(lineWidth: 1, dash: [5, 4])
                    )
            )
            .contentShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
        }
        .buttonStyle(PressableButtonStyle())
        .disabled(appState.isCreatingTerminal || !appState.isConnected)
        .listRowInsets(EdgeInsets(top: 3, leading: 16, bottom: 4, trailing: 16))
        .listRowBackground(Color.clear)
        .listRowSeparator(.hidden)
    }

    @ViewBuilder
    private var emptyStateView: some View {
        Section {
            Group {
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
                        .buttonStyle(.borderedProminent)
                        .tint(KumuTheme.accent)
                    }
                } else {
                    ContentUnavailableView(
                        "暂无终端",
                        systemImage: "terminal",
                        description: Text("点右上角 + 新建一个终端，或在桌面端 Kumu 打开项目。")
                    )
                }
            }
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity)
            .kumuCard(cornerRadius: 16, shadowRadius: 6, shadowY: 2)
            .listRowInsets(EdgeInsets(top: 8, leading: 16, bottom: 8, trailing: 16))
            .listRowBackground(Color.clear)
            .listRowSeparator(.hidden)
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
                newTerminalToolbarLabel
            }
            .tint(.primary)
            .disabled(appState.isCreatingTerminal || !appState.isConnected)
            .accessibilityLabel("新建终端")
        } else {
            Button {
                openNewTerminal(projectId: appState.projects.first?.id)
            } label: {
                newTerminalToolbarLabel
            }
            .tint(.primary)
            .disabled(appState.isCreatingTerminal || !appState.isConnected)
            .accessibilityLabel("新建终端")
        }
    }

    @ViewBuilder
    private var newTerminalToolbarLabel: some View {
        if #available(iOS 26.0, *) {
            Image(systemName: "plus")
                .font(.body.weight(.semibold))
                .foregroundStyle(Color(uiColor: .label))
        } else {
            Image(systemName: "plus")
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(.primary)
                .frame(width: 32, height: 32)
                .background(KumuTheme.surface, in: Circle())
                .overlay(
                    Circle()
                        .strokeBorder(KumuTheme.border, lineWidth: 1)
                )
                .shadow(color: KumuTheme.cardShadow, radius: 6, y: 2)
        }
    }

    private func projectHeader(_ project: ProjectSummary, isCollapsed: Bool, count: Int) -> some View {
        HStack(spacing: 8) {
            Button {
                Haptics.selection()
                if reduceMotion {
                    toggleProject(project.id, isCollapsed: isCollapsed)
                } else {
                    withAnimation(.easeInOut(duration: 0.16)) {
                        toggleProject(project.id, isCollapsed: isCollapsed)
                    }
                }
            } label: {
                HStack(spacing: 8) {
                    KumuIconBadge(
                        systemName: "folder.fill",
                        tint: project.selected ? KumuTheme.accent : Color(uiColor: .secondaryLabel),
                        size: 26
                    )
                    Text(project.name)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(Color(uiColor: .label))
                        .lineLimit(1)
                        .truncationMode(.tail)
                    if project.selected {
                        Text("当前")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(KumuTheme.accent)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2)
                            .background(KumuTheme.accent.opacity(0.13), in: Capsule())
                    }
                    if count > 0 {
                        Text("\(count)")
                            .font(.caption2.monospacedDigit().weight(.semibold))
                            .foregroundStyle(Color(uiColor: .secondaryLabel))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(KumuTheme.secondarySurface, in: Capsule())
                    }
                    Image(systemName: isCollapsed ? "chevron.right" : "chevron.down")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(Color(uiColor: .secondaryLabel))
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(isCollapsed ? "展开 \(project.name)" : "折叠 \(project.name)")

            Spacer(minLength: 8)

            Menu {
                Button(role: .destructive) {
                    Haptics.selection()
                    projectPendingRemoval = project
                } label: {
                    Label("移除项目", systemImage: "trash")
                }
            } label: {
                Image(systemName: "ellipsis")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(Color(uiColor: .secondaryLabel))
                    .frame(width: 28, height: 28)
                    .background(KumuTheme.secondarySurface.opacity(0.85), in: Circle())
            }
            .buttonStyle(.plain)
            .disabled(!appState.isConnected)
            .accessibilityLabel("\(project.name) 项目操作")

            Button {
                openNewTerminal(projectId: project.id)
            } label: {
                Image(systemName: "plus")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(Color(uiColor: .secondaryLabel))
                    .frame(width: 28, height: 28)
                    .background(KumuTheme.secondarySurface.opacity(0.85), in: Circle())
            }
            .buttonStyle(.plain)
            .disabled(appState.isCreatingTerminal || !appState.isConnected)
            .accessibilityLabel("在 \(project.name) 中新建终端")
        }
        .listRowInsets(EdgeInsets(top: 6, leading: 16, bottom: 4, trailing: 16))
        .textCase(nil)
    }

    private func toggleProject(_ projectId: Int64, isCollapsed: Bool) {
        if isCollapsed {
            collapsedProjects.remove(projectId)
        } else {
            collapsedProjects.insert(projectId)
        }
    }

    private func open(_ pane: PaneSummary) {
        Haptics.selection()
        path.append(pane)
    }

    private func respond(_ pane: PaneSummary, text: String) {
        Haptics.mediumTap()
        Task { await appState.sendQuickText(paneId: pane.id, text: text, enter: true) }
    }

    private func close(_ pane: PaneSummary) {
        Task { await appState.closePane(paneId: pane.id) }
    }

    private func removeProject(_ project: ProjectSummary) {
        Task { await appState.removeProject(projectId: project.id) }
    }

    private func openNewTerminal(projectId: Int64?) {
        Task {
            if let created = await appState.createTerminal(projectId: projectId) {
                path.append(created)
            }
        }
    }
}

/// One inbox card. Tapping opens the terminal; permission cards expose the
/// two answers as a full-width action row so approving never costs a
/// navigation.
private struct InboxPaneRow: View {
    @Environment(\.colorScheme) private var colorScheme

    let pane: PaneSummary
    let prominent: Bool
    let onOpen: () -> Void
    let onApprove: (() -> Void)?
    let onDeny: (() -> Void)?

    private var statusColor: Color {
        KumuTheme.statusColor(for: pane)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: prominent && onApprove != nil ? 12 : 0) {
            Button(action: onOpen) {
                HStack(spacing: 12) {
                    leadingBadge

                    VStack(alignment: .leading, spacing: 3) {
                        HStack(spacing: 6) {
                            Text(pane.displayTitle)
                                .font(.subheadline.weight(.semibold))
                                .foregroundStyle(.primary)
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

                    trailing
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("\(pane.displayTitle)，\(pane.statusLabel)")

            if let onApprove {
                HStack(spacing: 10) {
                    quickAction("允许", tint: KumuTheme.statusRunning, filled: true, action: onApprove)
                    if let onDeny {
                        quickAction("拒绝", tint: KumuTheme.statusFailed, filled: false, action: onDeny)
                    }
                }
            }
        }
        .padding(prominent ? 14 : 12)
        .kumuCard(
            cornerRadius: prominent ? 18 : 16,
            borderColor: prominent ? statusColor.opacity(0.38) : KumuTheme.border,
            shadowRadius: prominent ? 12 : 6,
            shadowY: prominent ? 5 : 2
        )
    }

    @ViewBuilder
    private var leadingBadge: some View {
        if pane.isAgent {
            if let symbol = agentStatusSymbol {
                KumuIconBadge(systemName: symbol, tint: statusColor, size: 38)
            } else {
                ZStack {
                    RoundedRectangle(cornerRadius: 11.4, style: .continuous)
                        .fill(statusColor.opacity(0.13))
                        .frame(width: 38, height: 38)
                    Circle()
                        .fill(statusColor.opacity(0.24))
                        .frame(width: 20, height: 20)
                    Circle()
                        .fill(statusColor)
                        .frame(width: 10, height: 10)
                }
                .accessibilityHidden(true)
            }
        } else {
            KumuIconBadge(systemName: "terminal", tint: .secondary, size: 38)
        }
    }

    private var agentStatusSymbol: String? {
        if pane.exited { return "stop.circle.fill" }
        switch pane.state {
        case "waiting":
            return pane.attention == "permission"
                ? "hand.raised.fill"
                : "ellipsis.bubble.fill"
        case "failed":
            return "exclamationmark.triangle.fill"
        case "completed":
            return "checkmark.circle.fill"
        case "running":
            return nil
        default:
            return "sparkles"
        }
    }

    @ViewBuilder
    private var trailing: some View {
        HStack(spacing: 6) {
            if pane.isAgent {
                StatusBadge(pane: pane)
            } else if pane.exited {
                Text("已退出")
                    .font(.caption2.weight(.medium))
                    .foregroundStyle(.secondary)
            }
            if !(prominent && onApprove != nil) {
                Image(systemName: "chevron.right")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(.tertiary)
            }
        }
    }

    private func quickAction(
        _ title: String,
        tint: Color,
        filled: Bool,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Text(title)
                .font(.subheadline.weight(.semibold))
                // The filled tint is the light status green in dark mode,
                // where white text would be unreadable.
                .foregroundStyle(
                    filled
                        ? KumuTheme.ctaForeground(for: colorScheme)
                        : tint
                )
                .frame(maxWidth: .infinity)
                .frame(minHeight: 40)
                .background(
                    Capsule().fill(filled ? tint : tint.opacity(0.13))
                )
        }
        .buttonStyle(PressableButtonStyle())
        .accessibilityLabel(title)
    }

    /// The project already frames every grouped row, so ordinary rows lead
    /// with tab/agent instead of repeating the project name; pinned
    /// "需要你" cards span projects and keep it.
    private var subtitle: String {
        var parts: [String] = []
        if prominent {
            parts.append(pane.projectName)
        }
        if let tab = pane.tabName, !tab.isEmpty {
            parts.append(tab)
        }
        if let agent = pane.agent, !agent.isEmpty {
            parts.append(agent)
        } else if !pane.command.isEmpty {
            parts.append(pane.command)
        }
        if parts.isEmpty {
            parts.append(pane.projectName)
        }
        return parts.joined(separator: " · ")
    }
}
