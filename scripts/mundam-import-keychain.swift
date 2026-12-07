import Foundation
import Security

// The development CLI uses the current user's file-based Keychain.
let service = "com.marcusmaia.mundam.import-client.v1"
let profileLimit = 32 * 1024

enum ProfileError: Error {
    case invalidRecord
    case keychain(OSStatus)
}

func openKeychain() throws -> SecKeychain {
    var keychain: SecKeychain?
    let status: OSStatus
    #if MUNDAM_KEYCHAIN_TEST
        let path = ProcessInfo.processInfo.environment["MUNDAM_TEST_KEYCHAIN"] ?? ""
        status = SecKeychainOpen(path, &keychain)
    #else
        status = SecKeychainCopyDefault(&keychain)
    #endif
    guard status == errSecSuccess, let keychain else { throw ProfileError.keychain(status) }
    var state: SecKeychainStatus = 0
    let stateStatus = SecKeychainGetStatus(keychain, &state)
    guard stateStatus == errSecSuccess else { throw ProfileError.keychain(stateStatus) }
    guard state & SecKeychainStatus(kSecUnlockStateStatus) != 0 else {
        throw ProfileError.keychain(errSecInteractionNotAllowed)
    }
    return keychain
}

func profileInput() throws -> Data {
    var data = Data()
    while let bytes = try FileHandle.standardInput.read(upToCount: profileLimit + 1 - data.count), !bytes.isEmpty {
        data.append(bytes)
        guard data.count <= profileLimit else { throw ProfileError.invalidRecord }
    }
    guard !data.isEmpty else { throw ProfileError.invalidRecord }
    return data
}

func run() throws {
    let arguments = CommandLine.arguments
    guard arguments.count == 3 else { throw ProfileError.invalidRecord }
    let operation = arguments[1]
    let account = arguments[2]
    guard account.utf8.count == 64, account.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) else {
        throw ProfileError.invalidRecord
    }

    let keychain = try openKeychain()
    var query: [String: Any] = [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: service,
        kSecAttrAccount as String: account,
        kSecUseAuthenticationUI as String: kSecUseAuthenticationUIFail
    ]
    if operation == "save" {
        query[kSecUseKeychain as String] = keychain
        query[kSecValueData as String] = try profileInput()
        let status = SecItemAdd(query as CFDictionary, nil)
        guard status == errSecSuccess else { throw ProfileError.keychain(status) }
        return
    }
    guard operation == "exists" || operation == "load" else { throw ProfileError.invalidRecord }
    query[kSecMatchSearchList as String] = [keychain]
    query[kSecReturnData as String] = operation == "load"
    var result: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &result)
    guard status == errSecSuccess else { throw ProfileError.keychain(status) }
    if operation == "load" {
        guard let data = result as? Data, !data.isEmpty, data.count <= profileLimit else {
            throw ProfileError.invalidRecord
        }
        try FileHandle.standardOutput.write(contentsOf: data)
    }
}

do {
    try run()
} catch ProfileError.keychain(errSecItemNotFound) {
    exit(3)
} catch ProfileError.keychain(errSecDuplicateItem) {
    exit(4)
} catch {
    exit(1)
}
