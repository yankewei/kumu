import SwiftUI
import UIKit

struct ConnectView: View {
    @Bindable var appState: AppState
    @State private var showScanner = false

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Button {
                        showScanner = true
                    } label: {
                        HStack {
                            Spacer()
                            Label("Scan QR Code", systemImage: "qrcode.viewfinder")
                                .fontWeight(.semibold)
                            Spacer()
                        }
                        .padding(.vertical, 4)
                    }
                    .disabled(appState.isConnecting)

                    Button {
                        pasteAndConnect()
                    } label: {
                        HStack {
                            Spacer()
                            Label("Paste Pairing Link", systemImage: "doc.on.clipboard")
                            Spacer()
                        }
                    }
                    .disabled(appState.isConnecting)
                } header: {
                    Text("Quick Pair")
                } footer: {
                    Text("Click the phone icon in Kumu Desktop's bottom-left sidebar to show the QR code or copy the pairing link.")
                }

                if let error = appState.connectionError {
                    Section {
                        Label(error, systemImage: "exclamationmark.triangle.fill")
                            .foregroundStyle(.red)
                            .font(.footnote)
                    }
                }

                Section {
                    HStack {
                        Text("Host")
                            .foregroundStyle(.secondary)
                            .frame(width: 64, alignment: .leading)
                        TextField("127.0.0.1", text: $appState.host)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .keyboardType(.URL)
                    }
                    HStack {
                        Text("Port")
                            .foregroundStyle(.secondary)
                            .frame(width: 64, alignment: .leading)
                        TextField("9876", text: $appState.portText)
                            .keyboardType(.numberPad)
                    }
                    HStack {
                        Text("Token")
                            .foregroundStyle(.secondary)
                            .frame(width: 64, alignment: .leading)
                        SecureField("Token", text: $appState.token)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                    }

                    Button {
                        Task { await appState.connect() }
                    } label: {
                        HStack {
                            Spacer()
                            if appState.isConnecting {
                                ProgressView()
                                    .padding(.trailing, 8)
                                Text("Connecting...")
                            } else {
                                Text("Connect")
                                    .fontWeight(.semibold)
                            }
                            Spacer()
                        }
                    }
                    .disabled(appState.isConnecting || appState.token.isEmpty)
                } header: {
                    Text("Manual")
                }
            }
            .navigationTitle("Kumu")
            .sheet(isPresented: $showScanner) {
                QRScannerSheet { code in
                    Task { await appState.connect(with: code) }
                }
            }
        }
    }

    private func pasteAndConnect() {
        guard let clip = UIPasteboard.general.string, !clip.isEmpty else {
            appState.connectionError = "Clipboard is empty."
            return
        }
        Task { await appState.connect(with: clip) }
    }
}
