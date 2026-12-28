import ZeroCodeComputerUseMacOSCore
import XCTest
@testable import ZeroCodeComputerUseMacOS

final class AgentSessionOwnershipTests: XCTestCase {
    func testUnclaimedDisconnectDoesNotTerminateAgent() {
        var ownership = AgentSessionOwnership()

        XCTAssertFalse(ownership.disconnect(connection(12)))
    }

    func testUnauthenticatedConnectionCannotClaimOrRetainAgent() {
        var ownership = AgentSessionOwnership()

        XCTAssertEqual(ownership.registerConnection(connection(12), authenticated: false), .rejected)
        XCTAssertFalse(ownership.disconnect(connection(12)))
    }

    func testLastAuthenticatedDisconnectTerminatesAgent() {
        var ownership = AgentSessionOwnership()

        XCTAssertEqual(ownership.registerConnection(connection(12), authenticated: true), .claimed)
        XCTAssertTrue(ownership.disconnect(connection(12)))
    }

    func testAgentWaitsForEveryAuthenticatedConnectionToClose() {
        var ownership = AgentSessionOwnership()

        XCTAssertEqual(ownership.registerConnection(connection(12), authenticated: true), .claimed)
        XCTAssertEqual(ownership.registerConnection(connection(13), authenticated: true), .retained)
        XCTAssertFalse(ownership.disconnect(connection(12)))
        XCTAssertTrue(ownership.disconnect(connection(13)))
    }

    func testDuplicateRegistrationDoesNotRetainAgent() {
        var ownership = AgentSessionOwnership()

        XCTAssertEqual(ownership.registerConnection(connection(12), authenticated: true), .claimed)
        XCTAssertEqual(ownership.registerConnection(connection(12), authenticated: true), .rejected)
        XCTAssertTrue(ownership.disconnect(connection(12)))
    }

    func testClosedSessionRejectsNewConnections() {
        var ownership = AgentSessionOwnership()

        XCTAssertEqual(ownership.registerConnection(connection(12), authenticated: true), .claimed)
        XCTAssertTrue(ownership.disconnect(connection(12)))
        XCTAssertEqual(ownership.registerConnection(connection(13), authenticated: true), .rejected)
        XCTAssertFalse(ownership.disconnect(connection(13)))
    }

    func testStaleDisconnectCannotRemoveReusedFileDescriptorOwner() {
        var ownership = AgentSessionOwnership()
        let staleConnection = connection(12)
        let otherConnection = connection(13)
        let reusedDescriptorConnection = connection(14)

        XCTAssertEqual(ownership.registerConnection(staleConnection, authenticated: true), .claimed)
        XCTAssertEqual(ownership.registerConnection(otherConnection, authenticated: true), .retained)
        XCTAssertFalse(ownership.disconnect(staleConnection))
        XCTAssertEqual(
            ownership.registerConnection(reusedDescriptorConnection, authenticated: true),
            .retained
        )

        XCTAssertFalse(ownership.disconnect(staleConnection))
        XCTAssertFalse(ownership.disconnect(otherConnection))
        XCTAssertTrue(ownership.disconnect(reusedDescriptorConnection))
    }

    func testTokenlessSessionStillRequiresAuthorizedPeer() {
        XCTAssertFalse(isAuthenticatedAgentSession(
            expectedToken: nil,
            requestToken: nil,
            authorizedPeer: false
        ))
        XCTAssertTrue(isAuthenticatedAgentSession(
            expectedToken: nil,
            requestToken: nil,
            authorizedPeer: true
        ))
    }

    func testTokenSessionRequiresAuthorizedPeerAndMatchingToken() {
        XCTAssertFalse(isAuthenticatedAgentSession(
            expectedToken: "expected",
            requestToken: "expected",
            authorizedPeer: false
        ))
        XCTAssertFalse(isAuthenticatedAgentSession(
            expectedToken: "expected",
            requestToken: "wrong",
            authorizedPeer: true
        ))
        XCTAssertTrue(isAuthenticatedAgentSession(
            expectedToken: "expected",
            requestToken: "expected",
            authorizedPeer: true
        ))
    }

    /// Nothing the person grants in macOS lets a strange window in, so it does not hear
    /// `permission_denied`: the window answers that one with its permission card.
    func testAWindowThatIsNotLetInHearsToRestart() throws {
        let request = Request(id: 1, method: "handshake", params: nil, token: "expected")
        let answer = handleRequest(provider: Provider(), lanes: LaneLocks(), request: request,
                                   expectedToken: "expected", authorizedPeer: false) as? [String: Any]
        let refused = try XCTUnwrap(answer?["error"] as? [String: String])
        XCTAssertEqual(refused["code"], "provider_incompatible")
        XCTAssertTrue(try XCTUnwrap(refused["message"]).hasSuffix("restart ZeroCode"))
    }

    /// The window writes requests and nothing else: a line that is none is the last one read.
    func testNothingIsReadBehindALineThatIsNoRequest() throws {
        let path = NSTemporaryDirectory() + UUID().uuidString
        let listener = try SocketListener(socketPath: path, token: "expected", onSessionClaimed: {}, onSessionClosed: {})
        defer { listener.stop(); unlink(path) }
        func answer(to words: Data) -> String {
            var ends: [Int32] = [0, 0]
            XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &ends), 0)
            let caller = FileHandle(fileDescriptor: ends[1], closeOnDealloc: true)
            caller.write(words)
            shutdown(ends[1], SHUT_WR)
            listener.handleConnection(ends[0], connectionID: connection(1))
            return String(decoding: caller.readDataToEndOfFile(), as: UTF8.self)
        }
        let request = #"{"id":1,"method":"handshake","token":"expected"}"#
        let wide = try XCTUnwrap(request.data(using: .utf32BigEndian))
        XCTAssertTrue(answer(to: Data(request.utf8)).contains("provider_incompatible"))
        XCTAssertEqual(answer(to: Data("/a/folder\n\(request)".utf8)), "")
        XCTAssertEqual(answer(to: wide), "")
    }
}

private func connection(_ rawValue: UInt64) -> AgentSessionConnectionID {
    AgentSessionConnectionID(rawValue: rawValue)
}
