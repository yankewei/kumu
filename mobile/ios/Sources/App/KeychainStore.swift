import Foundation
import Security

/// Lightweight Keychain wrapper for persisting the pairing token securely.
enum KeychainStore {
    private static let service = "one.kumu.mobile"
    private static let tokenAccount = "pairing.token"
    private static let remoteTokenAccount = "pairing.remoteToken"

    static func saveToken(_ token: String) {
        save(token, account: tokenAccount)
    }

    static func loadToken() -> String? {
        load(account: tokenAccount)
    }

    static func deleteToken() {
        delete(account: tokenAccount)
    }

    static func saveRemoteToken(_ token: String) {
        save(token, account: remoteTokenAccount)
    }

    static func loadRemoteToken() -> String? {
        load(account: remoteTokenAccount)
    }

    static func deleteRemoteToken() {
        delete(account: remoteTokenAccount)
    }

    private static func save(_ value: String, account: String) {
        let data = Data(value.utf8)
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(query as CFDictionary)

        guard !value.isEmpty else { return }

        var addQuery = query
        addQuery[kSecValueData as String] = data
        addQuery[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(addQuery as CFDictionary, nil)
        #if DEBUG
        // Unsigned simulator builds can lack a keychain entitlement. Keep a
        // debug-only fallback so pairing still survives relaunch in development.
        if status != errSecSuccess {
            UserDefaults.standard.set(value, forKey: debugKey(account))
        } else {
            UserDefaults.standard.removeObject(forKey: debugKey(account))
        }
        #endif
    }

    private static func load(account: String) -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecSuccess, let data = result as? Data {
            return String(data: data, encoding: .utf8)
        }
        #if DEBUG
        if let fallback = UserDefaults.standard.string(forKey: debugKey(account)), !fallback.isEmpty {
            return fallback
        }
        #endif
        return nil
    }

    private static func delete(account: String) {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(query as CFDictionary)
        #if DEBUG
        UserDefaults.standard.removeObject(forKey: debugKey(account))
        #endif
    }

    #if DEBUG
    private static func debugKey(_ account: String) -> String {
        "kumu.debug.keychain.\(account)"
    }
    #endif
}
