import Foundation
import Security

/// Loads and stores the phone's persistent iroh secret key in the iOS Keychain.
/// The key must not iCloud-sync (per spec: "device private keys never leave devices").
enum KeychainHelper {
    private static let service = "ai.mew.mew"
    private static let account = "iroh-secret-key"

    static func loadOrCreateSecretKey() -> Data {
        switch load() {
        case .found(let existing):
            return existing
        case .notFound:
            break
        case .failed(let status):
            print("[KeychainHelper] SecItemCopyMatching failed with status \(status); refusing to overwrite persisted key")
            var fallback = [UInt8](repeating: 0, count: 32)
            let genStatus = SecRandomCopyBytes(kSecRandomDefault, 32, &fallback)
            guard genStatus == errSecSuccess else {
                fatalError("Failed to generate fallback secret key: \(genStatus)")
            }
            return Data(fallback)
        }
        // Generate a new 32-byte key
        var bytes = [UInt8](repeating: 0, count: 32)
        let status = SecRandomCopyBytes(kSecRandomDefault, 32, &bytes)
        guard status == errSecSuccess else {
            fatalError("Failed to generate secret key: \(status)")
        }
        let key = Data(bytes)
        let saveStatus = save(key)
        if saveStatus == errSecDuplicateItem, case .found(let existing) = load() {
            return existing
        }
        if saveStatus != errSecSuccess {
            print("[KeychainHelper] SecItemAdd failed with status \(saveStatus)")
        }
        return key
    }

    private enum LoadResult {
        case found(Data)
        case notFound
        case failed(OSStatus)
    }

    private static func load() -> LoadResult {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        if status == errSecSuccess, let data = item as? Data {
            return .found(data)
        }
        if status == errSecItemNotFound {
            return .notFound
        }
        return .failed(status)
    }

    private static func save(_ key: Data) -> OSStatus {
        let attributes: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecValueData as String: key,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]
        return SecItemAdd(attributes as CFDictionary, nil)
    }
}
