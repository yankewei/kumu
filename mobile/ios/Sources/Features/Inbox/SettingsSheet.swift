import SwiftUI

struct SettingsSheet: View {
    @Bindable var appState: AppState
    @Environment(\.dismiss) private var dismiss
    @State private var showDisconnectConfirm = false
    @State private var showForgetConfirm = false

    var body: some View {
        NavigationStack {
            List {
                Section("桌面连接") {
                    HStack {
                        Text("状态")
                        Spacer()
                        HStack(spacing: 6) {
                            Circle()
                                .fill(appState.isConnected ? KumuTheme.statusRunning : KumuTheme.statusPermission)
                                .frame(width: 8, height: 8)
                            Text(statusText)
                                .foregroundStyle(.secondary)
                        }
                    }

                    if let info = appState.hostInfo {
                        LabeledContent("主机", value: info.name)
                        LabeledContent("版本", value: "v\(info.version)")
                    } else if !appState.lastHostName.isEmpty {
                        LabeledContent("主机", value: appState.lastHostName)
                    }

                    if let lan = appState.lanEndpoint {
                        LabeledContent("局域网") {
                            Text(lan.displayAddress)
                                .font(.footnote.monospaced())
                                .foregroundStyle(.secondary)
                        }
                    }

                    if let remote = appState.remoteEndpoint {
                        LabeledContent("外网") {
                            Text(remote.displayAddress)
                                .font(.footnote.monospaced())
                                .foregroundStyle(.secondary)
                        }
                    }

                    if !appState.isConnected {
                        Button {
                            Haptics.lightTap()
                            Task { await appState.reconnectNow() }
                        } label: {
                            HStack {
                                Label(appState.isReconnecting ? "正在重连…" : "立即重连", systemImage: "arrow.clockwise")
                                Spacer()
                                if appState.isReconnecting {
                                    ProgressView().controlSize(.small)
                                }
                            }
                        }
                        .disabled(appState.isReconnecting)
                    }
                }

                Section("外观与终端") {
                    Picker("外观主题", selection: $appState.appearanceMode) {
                        ForEach(AppearanceMode.allCases) { mode in
                            Text(mode.title).tag(mode)
                        }
                    }

                    VStack(alignment: .leading, spacing: 8) {
                        Stepper(value: $appState.terminalFontSize, in: 9...20, step: 1) {
                            HStack {
                                Text("终端字号")
                                Spacer()
                                Text("\(Int(appState.terminalFontSize)) pt")
                                    .font(.subheadline.monospacedDigit())
                                    .foregroundStyle(.secondary)
                            }
                        }

                        Text("$ claude --status  ✓ ready (120×38)")
                            .font(.system(size: appState.terminalFontSize, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 6)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(KumuTheme.secondarySurface, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    }
                    .padding(.vertical, 2)
                }

                Section {
                    Button(role: .destructive) {
                        showDisconnectConfirm = true
                    } label: {
                        Label("断开连接", systemImage: "rectangle.portrait.and.arrow.right")
                    }

                    Button(role: .destructive) {
                        showForgetConfirm = true
                    } label: {
                        Label("断开并清除配对令牌", systemImage: "trash")
                    }
                } footer: {
                    Text("「断开连接」会保留主机信息，方便下次一键重连；「清除配对令牌」会从本机钥匙串移除 Token。")
                }
            }
            .navigationTitle("连接与设置")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("完成") { dismiss() }
                }
            }
            .confirmationDialog("确定要断开与桌面端的连接吗？", isPresented: $showDisconnectConfirm, titleVisibility: .visible) {
                Button("断开连接", role: .destructive) {
                    Task {
                        await appState.disconnect(forgetPairing: false)
                        dismiss()
                    }
                }
                Button("取消", role: .cancel) {}
            }
            .confirmationDialog("断开并清除本机保存的配对令牌？下次需要重新扫码或粘贴链接。", isPresented: $showForgetConfirm, titleVisibility: .visible) {
                Button("断开并清除", role: .destructive) {
                    Task {
                        await appState.disconnect(forgetPairing: true)
                        dismiss()
                    }
                }
                Button("取消", role: .cancel) {}
            }
        }
    }

    private var statusText: String {
        if appState.isConnected {
            if let route = appState.activeRoute {
                return "已连接 · \(route.displayName)"
            }
            return "已连接"
        }
        if appState.isReconnecting { return "正在重连…" }
        return "已断开"
    }
}
