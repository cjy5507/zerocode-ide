import CryptoKit
import Darwin
import Foundation
import Security

/// Whom the helper answers: the ZeroCode window, signed with the certificate
/// the helper itself is signed with and run with hardened runtime, which keeps
/// other programs' code out of it.
///
/// The caller is found by the audit token of its connection, and macOS checks
/// its running code against both the name and the certificate. A window built
/// for development is let in the same way, once it is signed
/// (`tools/signing/sign-as-window.sh`): there is one kind of helper, and what is
/// tested is what ships.
public struct CallerGate: Sendable {
    /// What the window is signed as (`identifier` in `tauri.conf.json`).
    private static let window = "dev.zerocode.app"

    /// What a caller has to satisfy, in the language `codesign -r` reads.
    /// Without one nobody is let in.
    private let requirement: String?

    /// Made once, when the helper starts: an update may take the helper's files
    /// away while it runs. A helper signed ad hoc has no certificate to hold a
    /// caller to, and answers nobody.
    public init() {
        requirement = Self.ownCertificate().map {
            "identifier \"\(Self.window)\" and certificate leaf = H\"\($0)\""
        }
    }

    /// Whether the program at the other end of `connection` is let in.
    public func admits(_ connection: Int32) -> Bool {
        var needed: SecRequirement?
        guard let requirement,
              SecRequirementCreateWithString(requirement as CFString, [], &needed) == errSecSuccess, let needed,
              let caller = Self.caller(on: connection)
        else { return false }
        return SecCodeCheckValidity(caller, [], needed) == errSecSuccess && Self.hardened(caller)
    }

    private static func caller(on connection: Int32) -> SecCode? {
        var token = audit_token_t()
        var length = socklen_t(MemoryLayout<audit_token_t>.size)
        guard getsockopt(connection, SOL_LOCAL, LOCAL_PEERTOKEN, &token, &length) == 0 else { return nil }
        let found = [kSecGuestAttributeAudit: withUnsafeBytes(of: token) { Data($0) }]
        var code: SecCode?
        guard SecCodeCopyGuestWithAttributes(nil, found as CFDictionary, [], &code) == errSecSuccess else { return nil }
        return code
    }

    private static func hardened(_ code: SecCode) -> Bool {
        guard let flags = signature(of: code)?[kSecCodeInfoFlags] as? UInt32 else { return false }
        return SecCodeSignatureFlags(rawValue: flags).contains(.runtime)
    }

    /// The certificate this process is signed with, as a requirement names it:
    /// its SHA-1.
    private static func ownCertificate() -> String? {
        var code: SecCode?
        guard SecCodeCopySelf([], &code) == errSecSuccess, let code,
              let leaf = (signature(of: code)?[kSecCodeInfoCertificates] as? [SecCertificate])?.first
        else { return nil }
        return Insecure.SHA1.hash(data: SecCertificateCopyData(leaf) as Data).map { String(format: "%02x", $0) }.joined()
    }

    /// What the signature of a running program says of it.
    private static func signature(of code: SecCode) -> NSDictionary? {
        var file: SecStaticCode?
        var facts: CFDictionary?
        guard SecCodeCopyStaticCode(code, [], &file) == errSecSuccess, let file,
              SecCodeCopySigningInformation(file, SecCSFlags(rawValue: kSecCSSigningInformation), &facts) == errSecSuccess
        else { return nil }
        return facts
    }
}
