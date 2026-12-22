import CoreGraphics
import XCTest
@testable import ZeroCodeComputerUseMacOS
@testable import ZeroCodeComputerUseMacOSCore

final class WindowTargetTests: XCTestCase {
    func testAQueuedOwnerIsBoundBeforeTheAppLockAndAfterIt() throws {
        let owner = WindowOwner(pid: 17, started: 200)
        let pin = JSONValue.object(["pid": .number(17), "started": .number(200)])
        XCTAssertNoThrow(try WindowOwner.requireReservation(pin, current: owner, live: { _ in owner }))
        for other in [nil, WindowOwner(pid: 18, started: 200), WindowOwner(pid: 17, started: 201)] {
            XCTAssertThrowsError(try WindowOwner.requireReservation(pin, current: other, live: { _ in other }))
            XCTAssertThrowsError(try WindowOwner.requireReservation(pin, current: owner, live: { _ in other }))
        }
        XCTAssertThrowsError(try WindowOwner.requireReservation(.null, current: owner, live: { _ in owner }))
    }

    private let a = WindowOwner(pid: 101, started: 1001)
    private let b = WindowOwner(pid: 202, started: 2002)
    private let bounds = CGRect(x: 20, y: 60, width: 400, height: 300)

    private func candidate(_ id: CGWindowID, layer: Int = 0) -> WindowCandidate {
        WindowCandidate(windowId: id, layer: layer, bounds: bounds, title: nil,
                        alpha: 1, isOnScreen: true, sharingState: 1)
    }

    func testBothFirstWindowsBelongToTheirRequestedAppsInEitherOrder() throws {
        for scope: [String: JSONValue] in [[:], ["session": .string("named")]] {
            let namespace = snapshotNamespace(scope)
            for order in [[a, b], [b, a]] {
                var cache = WindowSnapshotCache<WindowOwner>()
                func id(_ app: WindowOwner) -> CGWindowID { CGWindowID(app.pid + 10) }
                func found(_ app: WindowOwner, id requested: CGWindowID? = nil, index: Int? = nil) -> WindowOwner? {
                    let key = WindowSnapshotKey.selection(
                        namespace: namespace, owner: app, id: requested, index: index,
                        candidates: { [candidate(88, layer: 1), candidate(id(app))] },
                        focused: { id(app) })
                    return key.flatMap { cache.lookup($0) }
                }
                for app in order {
                    cache.remember(app, for: WindowSnapshotKey(namespace: namespace, owner: app, windowId: id(app)))
                }
                for (app, other) in [(a, b), (b, a)] {
                    XCTAssertEqual(found(app, index: 0), app)
                    XCTAssertEqual(found(app, id: id(app)), app)
                    XCTAssertEqual(found(app), app)
                    XCTAssertNil(found(app, id: id(other)))
                    XCTAssertNil(found(app, index: 1))
                }
            }
        }
    }

    func testAliasesAndIdenticalNamesUseTheProcessThatCurrentlyAnswers() throws {
        var cache = WindowSnapshotCache<String>()
        let key = WindowSnapshotKey(namespace: "default", owner: a, windowId: 111)
        cache.remember("original", for: key)
        func found(_ query: String, running: [WindowOwner]) -> String? {
            let app = running.first { app in
                query == "pid:\(app.pid)" || applicationAnswers(
                    to: query, name: "Fixture", bundleId: "test.fixture.\(app.pid)", otherNames: ["Alias"])
            }
            guard let app else { return nil }
            return cache.lookup(WindowSnapshotKey(namespace: "default", owner: app, windowId: 111))
        }
        for query in ["fixture", "ALIAS", "test.fixture.101", "pid:101"] {
            XCTAssertEqual(found(query, running: [a, b]), "original")
        }
        XCTAssertNil(found("Fixture", running: [b, a]))
        XCTAssertNil(found("Alias", running: [b]))
        XCTAssertNil(found("Fixture", running: []))
        XCTAssertNil(found("pid:101", running: [WindowOwner(pid: a.pid, started: a.started + 1)]))
        XCTAssertEqual(found("test.fixture.101", running: [b, a]), "original")
    }

    func testAnAliasChangingOwnerWhileWaitingCannotEnterAnotherAppsLane() throws {
        let request = RequestContext()
        XCTAssertThrowsError(try request.requireLaneOwner(a))
        request.laneOwner = a
        XCTAssertEqual(try request.requireLaneOwner(a), a)
        XCTAssertThrowsError(try request.requireLaneOwner(b))
        XCTAssertThrowsError(try request.requireLaneOwner(nil))
        XCTAssertThrowsError(try request.requireLaneOwner(WindowOwner(pid: a.pid, started: a.started + 1)))
    }

    func testTwoWindowsOfOneProcessCannotExchangeFieldNumbers() throws {
        let deadline = try SetValueDeadline(["timeoutMs": .number(20)], startedMs: 100)
        let context = RequestContext()
        var writes = 0
        func write(observed: Int?, containing: Int?) throws {
            try deadline.write(in: context, requireWindow: {
                try PressCertainty.requireElementWindow(
                    readFor: observed, target: 112, targetPID: a.pid, elementPID: { self.a.pid },
                    onSurface: false, menuWindows: nil, containingWindow: { containing },
                    same: ==, sheetParent: { _ in nil })
            }, nowMs: { 110 }) { writes += 1 }
        }
        for (observed, current): (Int?, Int?) in [(111, 111), (111, 112), (112, 111), (nil, 112), (112, nil)] {
            XCTAssertThrowsError(try write(observed: observed, containing: current)) {
                XCTAssertEqual($0 as? PressCertainty.Refusal, .observedWindowChanged)
            }
        }
        XCTAssertEqual(writes, 0)
        XCTAssertFalse(context.sent)
        try write(observed: 112, containing: 112)
        XCTAssertEqual(writes, 1)
    }

    func testFallbackRecordsAndWritesBothCheckTheWindow() throws {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
        let code = try String(contentsOf: root.appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift"), encoding: .utf8)
        XCTAssertFalse(code.contains("?? knownRecord(pid:"))
        XCTAssertTrue(code.contains("try knownRecord(in: cached, index: index)"))
        XCTAssertTrue(code.contains("try knownRecord(in: current, index: index)"))
        XCTAssertTrue(code.contains("try knownRecord(in: snapshot, index: index)"))
        let proof = "try requireRecordWindow(record, window: snapshot.axWindow, pid: snapshot.app.pid)"
        XCTAssertEqual(code.components(separatedBy: proof).count - 1, 2, "a process-table lookup and a field change")
        XCTAssertTrue(code.contains("try self.requireValueWindow(found, in: snapshot)"))
        XCTAssertTrue(code.contains("let id = identifiedWindowNumber(of: snapshot.axWindow)"))
        XCTAssertTrue(code.contains("id == snapshot.windowId, pidAttribute(snapshot.axWindow) == owner.pid"))
    }

    /// The look kept of the window the app is focused in answers an act that
    /// names no window, also when another window of the app stands at its
    /// frame (t-202069). One that nothing tells has no kept look: the act
    /// looks again.
    func testTheFocusedOfTwoWindowsAtOneFrameFindsItsOwnKeptLook() {
        let twins = [candidate(111), candidate(112)]
        var cache = WindowSnapshotCache<String>()
        for id: CGWindowID in [111, 112] {
            cache.remember("look \(id)", for: WindowSnapshotKey(namespace: "default", owner: a, windowId: id))
        }
        func kept(linked: CGWindowID?) -> String? {
            WindowSnapshotKey.selection(
                namespace: "default", owner: a, id: nil, index: nil, candidates: { twins },
                focused: { DesktopWindowPick.number(published: nil, frame: { bounds }, candidates: { twins }, linked: { linked }) }
            ).flatMap { cache.lookup($0) }
        }
        XCTAssertEqual(kept(linked: 112), "look 112")
        XCTAssertEqual(kept(linked: 111), "look 111")
        XCTAssertNil(kept(linked: nil))
        XCTAssertNil(kept(linked: 113))
    }

    /// A typed step's line drops the refusal's message, which can carry the
    /// value, so `window_stale` alone did not say which check refused an entry
    /// (t-202069). Every way out of the check says a fixed word of its own.
    func testEachExitOfTheValueWindowCheckRefusesByItsOwnWord() throws {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
        let code = try String(contentsOf: root.appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift"), encoding: .utf8)
        func body(_ start: String) throws -> String {
            let from = try XCTUnwrap(code.range(of: start), start)
            let to = try XCTUnwrap(code.range(of: "\n    }\n", range: from.upperBound..<code.endIndex), start)
            return String(code[from.lowerBound..<to.lowerBound])
        }
        func refused(_ reason: WindowStaleReason) -> String {
            "            throw ProviderError.backgroundRefusal(\"window_stale\", WindowStaleReason.\(reason).said("
        }
        let check = try body("private func requireValueWindow(")
        let record = try body("private func requireRecordWindow(")
        // In this order: a hidden window is in no list to be told in, so
        // where it stands is asked before which window it is.
        var asked = check.startIndex
        for (exit, reason) in [
            ("guard !record.onSurface else {\n", WindowStaleReason.fieldOnSurface),
            ("guard DesktopWindows.visibleBounds(windowId: snapshot.windowId, owner: owner) == snapshot.windowBounds else {\n", .windowMovedOrHidden),
            ("guard id == snapshot.windowId, pidAttribute(snapshot.axWindow) == owner.pid else {\n", .windowUnidentified),
        ] {
            let found = try XCTUnwrap(check.range(of: exit + refused(reason), range: asked..<check.endIndex), "\(reason)")
            asked = found.upperBound
        }
        XCTAssertTrue(check.contains("try requireRecordWindow(record, window: snapshot.axWindow, pid: snapshot.app.pid)"))
        XCTAssertTrue(record.contains("} catch {\n" + refused(.elementNotInWindow)))
        XCTAssertEqual(check.components(separatedBy: "throw ").count - 1, 3, "an exit of the check without a word")
        XCTAssertEqual(record.components(separatedBy: "throw ").count - 1, 1, "an exit of the element's check without a word")
        XCTAssertEqual(WindowStaleReason.allCases.count, 4)
    }

    func testAStaleWindowsReasonIsTheFirstWordOfItsRefusal() {
        var words = Set<String>()
        for reason in WindowStaleReason.allCases {
            XCTAssertEqual(reason.said("Look again"), "\(reason.rawValue): Look again")
            XCTAssertNotNil(reason.rawValue.range(of: "^[a-z]+(_[a-z]+)+$", options: .regularExpression), reason.rawValue)
            words.insert(reason.rawValue)
        }
        XCTAssertEqual(words.count, WindowStaleReason.allCases.count)
    }

    func testFocusAndWindowOrderAreResolvedAgain() {
        let first = WindowSnapshotKey(namespace: "default", owner: a, windowId: 111)
        let next = WindowSnapshotKey(namespace: "default", owner: a, windowId: 112)
        func chosen(_ focused: CGWindowID?, index: Int? = nil, id: CGWindowID? = nil) -> WindowSnapshotKey? {
            WindowSnapshotKey.selection(namespace: "default", owner: a, id: id, index: index,
                                        candidates: { [candidate(112), candidate(111)] }, focused: { focused })
        }
        XCTAssertEqual(chosen(111), first)
        XCTAssertEqual(chosen(112), next)
        XCTAssertNil(chosen(nil))
        XCTAssertEqual(chosen(111, index: 0), next)
        XCTAssertEqual(chosen(112, index: 1), first)
        XCTAssertEqual(chosen(nil, id: 111), first)
        XCTAssertNil(chosen(111, id: 0))
        XCTAssertNil(chosen(111, index: 0, id: 111))
    }

    func testNamespaceReplacementCapacityAndExpiry() {
        var cache = WindowSnapshotCache<Int>()
        let now = Date(timeIntervalSince1970: 100)
        let session = snapshotNamespace(["session": .string("one"), "worktree": .string("other")])
        XCTAssertEqual(session, snapshotNamespace(["session": .string("one")]))
        func key(_ scope: String, _ id: CGWindowID = 1) -> WindowSnapshotKey {
            WindowSnapshotKey(namespace: scope, owner: a, windowId: id)
        }
        cache.remember(11, for: key(session), now: now)
        for scope in [snapshotNamespace([:]), snapshotNamespace(["worktree": .string("one")]),
                      snapshotNamespace(["session": .string("two")])] {
            XCTAssertNil(cache.lookup(key(scope), now: now))
        }
        for _ in 0...ComputerSnapshotCachePolicy.maxEntries {
            cache.remember(12, for: key(session, 2), now: now)
        }
        XCTAssertEqual(cache.lookup(key(session), now: now), 11)
        for i in 3...(ComputerSnapshotCachePolicy.maxEntries + 1) {
            cache.remember(i, for: key(session, CGWindowID(i)), now: now)
        }
        XCTAssertNil(cache.lookup(key(session), now: now))
        XCTAssertEqual(cache.lookup(key(session, 2), now: now), 12)
        XCTAssertNil(cache.lookup(key(session, 2), now: now.addingTimeInterval(ComputerSnapshotCachePolicy.maxAge + 1)))
    }
}
