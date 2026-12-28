import CryptoKit
import Darwin
import Foundation
import Security

/// Whom the helper answers: the ZeroCode window, signed with the certificate
/// the helper itself is signed with and run with hardened runtime, which keeps
/// other programs' code out of it.
///
/// The caller is found by the audit token of its connection, and macOS checks
/// its running code against both the name and the certificate. The connection
/// has to be one the caller opened itself. A window built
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

    /// Whether the program at the other end of `connection` is let in. It is
    /// looked up once more at the end: its process number may have gone to
    /// another program meanwhile.
    public func admits(_ connection: Int32) -> Bool {
        var needed: SecRequirement?
        guard let requirement,
              SecRequirementCreateWithString(requirement as CFString, [], &needed) == errSecSuccess, let needed,
              let caller = Self.caller(on: connection), let code = Self.code(of: caller.token)
        else { return false }
        return SecCodeCheckValidity(code, [], needed) == errSecSuccess && Self.hardened(code)
            && Self.opened(connection, by: caller.pid) && Self.caller(on: connection)?.token == caller.token
    }

    /// The program that used the other end last. The token names one run of one
    /// program; its sixth word is the process number (`audit_token_to_pid`).
    private static func caller(on connection: Int32) -> (token: Data, pid: pid_t)? {
        var token = audit_token_t()
        var length = socklen_t(MemoryLayout<audit_token_t>.size)
        guard getsockopt(connection, SOL_LOCAL, LOCAL_PEERTOKEN, &token, &length) == 0 else { return nil }
        return (withUnsafeBytes(of: token) { Data($0) }, pid_t(bitPattern: token.val.5))
    }

    private static func code(of token: Data) -> SecCode? {
        var code: SecCode?
        guard SecCodeCopyGuestWithAttributes(nil, [kSecGuestAttributeAudit: token] as CFDictionary, [], &code) == errSecSuccess
        else { return nil }
        return code
    }

    /// Whether the process itself opened the other end of `connection`. Every
    /// connection the window opens is close-on-exec, and so is each copy it makes
    /// of one; what a program finds open when it starts never is.
    private static func opened(_ connection: Int32, by pid: pid_t) -> Bool {
        guard let other = descriptor(connection, of: getpid())?.psi.soi_proto.pri_un.unsi_conn_so else { return false }
        let one = MemoryLayout<proc_fdinfo>.stride
        let room = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, nil, 0)
        var open = [proc_fdinfo](repeating: proc_fdinfo(), count: Int(room) / one)
        let listed = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, &open, room)
        let held = open.prefix(Int(listed) / one).compactMap { descriptor($0.proc_fd, of: pid) }.filter { $0.psi.soi_so == other }
        return !held.isEmpty && held.allSatisfy { $0.pfi.fi_status & UInt32(PROC_FP_CLEXEC) != 0 }
    }

    /// What macOS tells of a process's open socket; nothing for another kind of file.
    private static func descriptor(_ file: Int32, of pid: pid_t) -> socket_fdinfo? {
        var facts = socket_fdinfo()
        let size = Int32(MemoryLayout<socket_fdinfo>.size)
        return proc_pidfdinfo(pid, file, PROC_PIDFDSOCKETINFO, &facts, size) == size ? facts : nil
    }

    private static func hardened(_ code: SecCode) -> Bool {
        guard let flags = signature(of: code)?[kSecCodeInfoFlags] as? UInt32 else { return false }
        return SecCodeSignatureFlags(rawValue: flags).contains(.runtime)
    }

    /// The certificate this process is signed with, as a requirement names it:
    /// its SHA-1. It is read from a file, which has to hold the code that runs
    /// and to meet the requirement sealed with that code.
    private static func ownCertificate() -> String? {
        var code: SecCode?
        var file: SecStaticCode?
        var sealed: SecRequirement?
        guard SecCodeCopySelf([], &code) == errSecSuccess, let code,
              SecCodeCopyStaticCode(code, [], &file) == errSecSuccess, let file,
              SecCodeCopyDesignatedRequirement(file, [], &sealed) == errSecSuccess, let sealed,
              SecCodeCheckValidity(code, [], sealed) == errSecSuccess,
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
