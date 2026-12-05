import SwiftUI

@main
struct KumuMobileApp: App {
    @State private var appState = AppState()

    var body: some Scene {
        WindowGroup {
            Group {
                if appState.isConnected {
                    InboxView(appState: appState)
                } else {
                    ConnectView(appState: appState)
                }
            }
            .preferredColorScheme(.light)
            .onOpenURL { url in
                Task { await appState.connect(with: url.absoluteString) }
            }
        }
    }
}
