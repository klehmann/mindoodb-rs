import Foundation
import Security

/// Protects the keys of the database. Random, only in the keychain of this device, and nobody can read it while the
/// device is locked.
enum Password {
    static func get() throws -> String {
        let item = Keychain(account: "password", accessible: kSecAttrAccessibleWhenUnlockedThisDeviceOnly)
        if let found = try item.read() { return found }
        var bytes = [UInt8](repeating: 0, count: 32)
        guard SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes) == errSecSuccess else { throw Keychain.Problem(status: errSecParam) }
        let new = Data(bytes).base64EncodedString()
        try item.write(new)
        return new
    }
}

/// One text in the keychain.
struct Keychain: @unchecked Sendable {
    let account: String
    /// When it can be read.
    let accessible: CFString
    private var item: [CFString: Any] { [kSecClass: kSecClassGenericPassword, kSecAttrService: "mindoodb", kSecAttrAccount: account] }

    /// Nil if there is none.
    func read() throws -> String? {
        var found: CFTypeRef?
        let status = SecItemCopyMatching(item.merging([kSecReturnData: true]) { $1 } as CFDictionary, &found)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let data = found as? Data else { throw Problem(status: status) }
        return String(decoding: data, as: UTF8.self)
    }
    func write(_ text: String) throws {
        let value: [CFString: Any] = [kSecValueData: Data(text.utf8), kSecAttrAccessible: accessible]
        var status = SecItemUpdate(item as CFDictionary, value as CFDictionary)
        if status == errSecItemNotFound { status = SecItemAdd(item.merging(value) { $1 } as CFDictionary, nil) }
        guard status == errSecSuccess else { throw Problem(status: status) }
    }
    func delete() throws {
        let status = SecItemDelete(item as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw Problem(status: status) }
    }
    struct Problem: LocalizedError {
        let status: OSStatus
        var errorDescription: String? { "The keychain refused: \(SecCopyErrorMessageString(status, nil) as String? ?? "\(status)")" }
    }
}
