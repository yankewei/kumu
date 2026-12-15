import SwiftUI

@main
struct KumuMobileApp: App {
    @State private var appState = AppState()
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            Group {
                if appState.isInWorkspace {
                    InboxView(appState: appState)
                } else {
                    ConnectView(appState: appState)
                }
            }
            .tint(KumuTheme.accent)
            .preferredColorScheme(appState.appearanceMode.colorScheme)
            .onOpenURL { url in
                appState.handleOpenURL(url)
            }
            .task {
                await appState.bootstrap()
            }
            .onChange(of: scenePhase) { _, newPhase in
                switch newPhase {
                case .active:
                    appState.handleSceneDidBecomeActive()
                case .inactive:
                    appState.handleSceneWillResignActive()
                case .background:
                    appState.handleSceneDidEnterBackground()
                @unknown default:
                    break
                }
            }
        }
    }
}
