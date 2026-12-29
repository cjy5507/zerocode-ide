import CoreGraphics
import XCTest
@testable import ZeroCodeComputerUseMacOS
@testable import ZeroCodeComputerUseMacOSCore

final class FrontWatchTests: XCTestCase {
    private let person: pid_t = 100
    private let launched: pid_t = 200
    private let other: pid_t = 300

    /// A desk of pids: the front at each look, and who gets it back.
    private func watch(_ fronts: [pid_t?], pressedAt: Set<Int> = [], quitFrom: Int? = nil, chose: ((Int) -> Bool)? = nil) -> (given: [pid_t], stopped: Bool, looks: Int) {
        var desk = fronts
        var look = -1
        var given: [pid_t] = []
        var current: pid_t?
        var watching = FrontWatch(original: person, launched: launched)
        let stopped = watching.run(
            until: { desk.isEmpty },
            front: {
                look += 1
                current = desk.removeFirst() ?? current
                return current
            },
            originalAlive: { quitFrom.map { look < $0 } ?? true },
            personChose: { chose?(look) ?? pressedAt.contains { $0 <= look } },
            giveBack: {
                given.append(self.person)
                current = self.person
            },
            pause: {}
        )
        return (given, stopped, look + 1)
    }

    func testAnAppThatTookTheFrontGivesItBack() {
        let run = watch([person, launched, person, person])
        XCTAssertEqual(run.given, [person])
        XCTAssertFalse(run.stopped)
    }

    func testAnAppThatComesForwardLateGivesItBackToo() {
        let run = watch(Array(repeating: person, count: 50) + [launched, person])
        XCTAssertEqual(run.given, [person])
    }

    func testNothingMovesWhenTheFrontStays() {
        XCTAssertEqual(watch([person, person, nil, person]).given, [])
    }

    func testThePersonGoingElsewhereEndsTheWatch() {
        let run = watch([person, other, launched, person])
        XCTAssertEqual(run.given, [], "the app they chose keeps the front")
        XCTAssertTrue(run.stopped)
        XCTAssertEqual(run.looks, 2)
    }

    func testThePersonPressingTheLaunchedAppKeepsIt() {
        let run = watch([person, launched, person], pressedAt: [1])
        XCTAssertEqual(run.given, [], "it is theirs now")
        XCTAssertTrue(run.stopped)
    }

    func testAnAppThatKeepsTakingTheFrontIsNotFought() {
        let run = watch(Array(repeating: launched, count: 9))
        XCTAssertEqual(run.given.count, FrontWatch.givesBack)
        XCTAssertTrue(run.stopped)
    }

    func testABlankMomentIsNoChoice() {
        var watching = FrontWatch(original: person, launched: launched)
        XCTAssertEqual(watching.see(front: nil, originalAlive: true, personChose: false), .keepWatching)
        XCTAssertEqual(watching.see(front: launched, originalAlive: true, personChose: false), .giveBack)
    }

    /// The person quit their app meanwhile: giving it back would open it again.
    func testAnAppThePersonQuitIsNotOpenedAgain() {
        let run = watch([person, launched, launched], quitFrom: 1)
        XCTAssertEqual(run.given, [])
        XCTAssertTrue(run.stopped)
        XCTAssertEqual(run.looks, 2)
    }

    /// Pressed a while before the launched app came forward: what came forward
    /// after the person chose is theirs.
    func testAChoiceOfThePersonsSinceTheLaunchLeavesTheFrontAlone() {
        let run = watch([person, person, person, launched, person], pressedAt: [0])
        XCTAssertEqual(run.given, [])
        XCTAssertTrue(run.stopped)
    }

    /// TR-21 (11-17): the person typed on in their own app while the launched
    /// one came forward. Their keys are no choice of it: it goes back, and the
    /// watch goes on.
    func testTypingOnWhileTheLaunchedAppTakesTheFrontGivesItBack() {
        let typing = DesktopBorrow.Reading(sinceKey: 0.05, sincePointer: 0.2, modifierHeld: true, sinceModifier: 0.1)
        let run = watch([person, launched, person, person], chose: { _ in
            FrontWatch.personChose(sinceLaunch: 2, reading: typing, commandHeld: false, sinceClick: 40)
        })
        XCTAssertEqual(run.given, [person], "the launched app does not keep the person's keys")
        XCTAssertFalse(run.stopped)
    }

    // MARK: - The person's choice, from the system's table

    func testAPressOlderThanTheLaunchIsNoChoice() {
        let reading = DesktopBorrow.Reading(sinceKey: 5, sincePointer: 9)
        XCTAssertFalse(FrontWatch.personChose(sinceLaunch: 2, reading: reading, commandHeld: false, sinceClick: 5))
    }

    /// Typing — ⇧ held for a capital too — and moving the pointer choose no app.
    func testTypingAndMovingThePointerSinceTheLaunchChooseNoApp() {
        let typing = DesktopBorrow.Reading(sinceKey: 0.05, sincePointer: 9, modifierHeld: true, sinceModifier: 0.05)
        XCTAssertFalse(FrontWatch.personChose(sinceLaunch: 2, reading: typing, commandHeld: false, sinceClick: 40), "keys")
        let moving = DesktopBorrow.Reading(sinceKey: 9, sincePointer: 0.05)
        XCTAssertFalse(FrontWatch.personChose(sinceLaunch: 2, reading: moving, commandHeld: false, sinceClick: 40), "the pointer moving")
    }

    func testAPressAButtonHeldOrCommandHeldIsTheirChoice() {
        let still = DesktopBorrow.Reading(sinceKey: 9, sincePointer: 9)
        XCTAssertTrue(FrontWatch.personChose(sinceLaunch: 2, reading: still, commandHeld: false, sinceClick: 1.5), "a press since the launch")
        XCTAssertTrue(FrontWatch.personChose(sinceLaunch: 2, reading: .init(sinceKey: 9, sincePointer: 9, buttonHeld: true), commandHeld: false, sinceClick: 40), "a button held down")
        XCTAssertTrue(FrontWatch.personChose(sinceLaunch: 2, reading: still, commandHeld: true, sinceClick: 40), "⌘ held, as ⌘Tab")
    }

    /// ⌘ chooses an app (⌘Tab, ⌘Space); ⇧ is typing, and ⌃ ⌥ go with keys in the
    /// app in front — a remote desktop's copy and paste.
    func testOnlyCommandChoosesAnApp() {
        XCTAssertTrue(FrontWatch.choosesAnApp([.maskCommand]))
        XCTAssertTrue(FrontWatch.choosesAnApp([.maskCommand, .maskShift]))
        XCTAssertFalse(FrontWatch.choosesAnApp([]))
        XCTAssertFalse(FrontWatch.choosesAnApp([.maskShift]), "a capital letter")
        XCTAssertFalse(FrontWatch.choosesAnApp([.maskControl]), "⌃C in a remote desktop")
        XCTAssertFalse(FrontWatch.choosesAnApp([.maskAlternate]), "⌥ for an accent")
    }

    /// The helper's own desktop presses go through the HID tap, which the table
    /// may count: an age that matches one is that press, not the person.
    func testTheHelpersOwnPressIsNotThePersons() {
        let reading = DesktopBorrow.Reading(sinceKey: 9, sincePointer: 0.3, sinceOwnPointer: 0.28)
        XCTAssertFalse(FrontWatch.personChose(sinceLaunch: 2, reading: reading, commandHeld: false, sinceClick: 0.3))
    }

    // MARK: - A launch watch whose say is gone

    /// The helper began another open or brought an app forward itself, or the
    /// operator stopped: what is in front is no longer this watch's to move,
    /// though it would have been for 10 s.
    func testALaunchWatchGivesNothingBackOnceItsSayIsGone() {
        var watching = FrontWatch(original: person, launched: launched)
        XCTAssertEqual(watching.see(front: launched, originalAlive: true, personChose: false, superseded: true), .stop)
        XCTAssertEqual(watching.givenBack, 0)
        XCTAssertEqual(watching.see(front: launched, originalAlive: true, personChose: false, superseded: false), .giveBack, "with its say it gives back as before")
    }

    func testALaunchWatchEndsAtTheLookThatFindsItsSayGone() {
        var looks = 0
        var given = 0
        var watching = FrontWatch(original: person, launched: launched)
        let stopped = watching.run(
            until: { looks >= 10 },
            front: {
                looks += 1
                return looks < 3 ? self.person : self.launched
            },
            originalAlive: { true },
            personChose: { false },
            superseded: { looks >= 3 },
            giveBack: { given += 1 },
            pause: {}
        )
        XCTAssertTrue(stopped)
        XCTAssertEqual(given, 0, "the launched app took the front at the look its say was gone")
        XCTAssertEqual(looks, 3)
    }

    /// A watch that looks again just before it moves asks twice and gives back once.
    func testJudgingCountsNoGiveBackAndSeeingCountsEach() {
        var watching = FrontWatch(original: person, launched: launched)
        XCTAssertEqual(watching.judge(front: launched, originalAlive: true, personChose: false), .giveBack)
        XCTAssertEqual(watching.judge(front: launched, originalAlive: true, personChose: false), .giveBack)
        XCTAssertEqual(watching.givenBack, 0)
        XCTAssertEqual(watching.see(front: launched, originalAlive: true, personChose: false), .giveBack)
        XCTAssertEqual(watching.givenBack, 1)
        XCTAssertEqual(watching.judge(front: launched, originalAlive: true, personChose: false, superseded: true), .stop)
    }
}

/// What a watch stands on: the helper's own moves of the front, the opens that
/// began, and the operator's stop.
final class FrontStandingTests: XCTestCase {
    func testAStandingHoldsWhileNothingMoved() {
        let epoch = FrontEpoch()
        let begun = epoch.begin(stopRevision: 7)
        XCTAssertTrue(begun.holds(epoch.standing(stopRevision: 7)))
    }

    func testAnOpenThatBeginsLaterTakesTheSayFromEveryEarlierOne() {
        let epoch = FrontEpoch()
        let first = epoch.begin(stopRevision: 7)
        let second = epoch.begin(stopRevision: 7)
        let now = epoch.standing(stopRevision: 7)
        XCTAssertFalse(first.holds(now))
        XCTAssertTrue(second.holds(now), "the open that began last stands on what holds from its own start")
    }

    func testTheHelpersOwnMoveOfTheFrontTakesTheSayFromEveryWatchBegunBeforeIt() {
        let epoch = FrontEpoch()
        let before = epoch.begin(stopRevision: 7)
        epoch.advance()
        XCTAssertFalse(before.holds(epoch.standing(stopRevision: 7)))
        let after = epoch.begin(stopRevision: 7)
        XCTAssertTrue(after.holds(epoch.standing(stopRevision: 7)), "a watch begun after the move stands")
    }

    func testAStopOrAResumeOfTheOperatorTakesTheSay() {
        let epoch = FrontEpoch()
        let begun = epoch.begin(stopRevision: 7)
        XCTAssertFalse(begun.holds(epoch.standing(stopRevision: 8)), "the ledger's stop revision moved")
        XCTAssertFalse(begun.holds(epoch.standing(stopRevision: nil)), "the ledger stands stopped now")
    }

    /// Nothing to compare is not the same revision twice: a watch begun while the
    /// ledger stood stopped never had a say.
    func testALedgerThatStoodStoppedAtTheOpenNeverHolds() {
        let epoch = FrontEpoch()
        let begun = epoch.begin(stopRevision: nil)
        XCTAssertFalse(begun.holds(epoch.standing(stopRevision: nil)))
        XCTAssertFalse(begun.holds(epoch.standing(stopRevision: 7)))
    }

    func testEveryMoveIsCountedFromEveryThread() {
        let epoch = FrontEpoch()
        DispatchQueue.concurrentPerform(iterations: 2_000) { _ in epoch.advance() }
        XCTAssertEqual(epoch.standing(stopRevision: 1).epoch, 2_000)
    }

    /// The operator's real ledger, as the helper reads it (`runningRevision`): a
    /// stop takes the say of every watch that began before it, and a resume does
    /// not give it back. Whatever the test leaves standing, the person lifts.
    func testTheRealLedgersStopTakesTheSayAndItsResumeDoesNotGiveItBack() throws {
        let clock = FakeClock()
        let hand = OperatorHand(poster: RecordingPoster(), clock: clock, sleeper: ScriptedSleeper(clock: clock), tag: 1)
        try OperatorGuardHost.resume(resetBudget: false, by: .person, hand: hand)
        defer { try? OperatorGuardHost.resume(resetBudget: false, by: .person, hand: hand) }
        let epoch = FrontEpoch()
        let begun = epoch.begin(stopRevision: OperatorGuardHost.runningRevision())
        XCTAssertNotNil(begun.stopRevision, "the ledger runs")
        XCTAssertTrue(begun.holds(epoch.standing(stopRevision: OperatorGuardHost.runningRevision())))

        OperatorGuardHost.stop(reason: StopReason.request, hand: hand)
        XCTAssertNil(OperatorGuardHost.runningRevision(), "a stopped ledger has no revision to stand on")
        XCTAssertFalse(begun.holds(epoch.standing(stopRevision: OperatorGuardHost.runningRevision())), "stopped")
        let whileStopped = epoch.begin(stopRevision: OperatorGuardHost.runningRevision())
        XCTAssertFalse(whileStopped.holds(epoch.standing(stopRevision: OperatorGuardHost.runningRevision())), "begun while stopped")

        try OperatorGuardHost.resume(resetBudget: false, by: .person, hand: hand)
        XCTAssertNotNil(OperatorGuardHost.runningRevision())
        XCTAssertFalse(begun.holds(epoch.standing(stopRevision: OperatorGuardHost.runningRevision())), "resumed: the stop in between still took the say")
        let after = epoch.begin(stopRevision: OperatorGuardHost.runningRevision())
        XCTAssertTrue(after.holds(epoch.standing(stopRevision: OperatorGuardHost.runningRevision())), "a watch begun after the resume stands")
    }
}

/// A background open into an app that was already running: the app brings itself
/// to the front as it takes the address, and the person's app goes back in front
/// once — unless something says it should not. A simulated clock and injected
/// reads: no real front, no real app.
final class OpenBehindWatchTests: XCTestCase {
    /// The world one watch looks at. It changes at a time on the clock or at a
    /// look; the watch's reads come from it, and its sleeps move the clock.
    private final class Desk {
        static let person: pid_t = 100
        static let opened: pid_t = 200
        static let other: pid_t = 300

        var clock = 0.0
        /// Looks at the front so far: the recheck before a give-back is one more.
        var looks = 0
        /// The app the person had in front when the open began.
        var original: pid_t = Desk.person
        var front: pid_t? = Desk.person
        var personAlive = true
        /// Where the person's press falls on the clock; nil: none since the open.
        var pressedAt: Double?
        var modifiers: CGEventFlags = []
        /// The operator ledger's stop revision; nil while it stands stopped.
        var ledger: UInt64? = 7
        /// Whether the opened app takes the front again the moment it is given back.
        var takesItAgain = false
        let epoch = FrontEpoch()
        private(set) var given: [pid_t] = []
        private var changes: [(due: (Desk) -> Bool, change: (Desk) -> Void)] = []

        /// Happens once, at the first look at or after `seconds` on the clock.
        func at(_ seconds: Double, _ change: @escaping (Desk) -> Void) {
            changes.append((due: { $0.clock >= seconds - 1e-9 }, change: change))
        }

        /// Happens once, at look number `look`, counted from 1.
        func atLook(_ look: Int, _ change: @escaping (Desk) -> Void) {
            changes.append((due: { $0.looks >= look }, change: change))
        }

        private func applyDueChanges() {
            let due = changes.filter { $0.due(self) }
            changes = changes.filter { !$0.due(self) }
            for entry in due { entry.change(self) }
        }

        @discardableResult
        func run() -> OpenBehindWatch.End {
            let begun = epoch.begin(stopRevision: ledger)
            let watch = OpenBehindWatch(original: original, opened: Desk.opened)
            return watch.run(
                now: { self.clock },
                front: {
                    self.looks += 1
                    self.applyDueChanges()
                    return self.front
                },
                originalAlive: { self.personAlive },
                personChose: {
                    FrontWatch.personChose(
                        sinceLaunch: self.clock,
                        reading: DesktopBorrow.Reading(sinceKey: 9, sincePointer: 9),
                        commandHeld: FrontWatch.choosesAnApp(self.modifiers),
                        sinceClick: self.pressedAt.map { self.clock - $0 } ?? .infinity
                    )
                },
                superseded: { !begun.holds(self.epoch.standing(stopRevision: self.ledger)) },
                giveBack: {
                    self.given.append(Desk.person)
                    self.front = self.takesItAgain ? Desk.opened : Desk.person
                },
                sleep: { self.clock += $0 }
            )
        }
    }

    /// An open whose app takes the front `seconds` after it: at the fifth look
    /// for 0.2 s, the looks being 50 ms apart.
    private func opening(takesTheFrontAt seconds: Double = 0.2) -> Desk {
        let desk = Desk()
        desk.at(seconds) { $0.front = Desk.opened }
        return desk
    }

    // MARK: - The give-back

    func testAnAppAlreadyRunningThatTakesTheFrontGoesBackOnce() {
        let desk = opening()
        XCTAssertEqual(desk.run(), .gaveBack)
        XCTAssertEqual(desk.given, [Desk.person], "exactly one give-back")
        XCTAssertEqual(desk.front, Desk.person)
        XCTAssertEqual(desk.looks, 6, "the fifth look found the app in front, the sixth was the look right before the move")
        XCTAssertEqual(desk.clock, 0.2, accuracy: 1e-9, "the watch ended with the give-back")
    }

    /// Chrome was in front by the first look in every measured run: the open's
    /// own answer already finds it there, and nothing waits before the first look.
    func testAnAppThatTookTheFrontDuringTheOpenGoesBackAtTheFirstLook() {
        let desk = Desk()
        desk.front = Desk.opened
        XCTAssertEqual(desk.run(), .gaveBack)
        XCTAssertEqual(desk.given, [Desk.person])
        XCTAssertEqual(desk.clock, 0, "no sleep before the give-back")
        XCTAssertEqual(desk.looks, 2)
    }

    func testAnAppThatComesForwardLateWithinTheBoundGoesBackToo() {
        let desk = opening(takesTheFrontAt: 0.9)
        XCTAssertEqual(desk.run(), .gaveBack)
        XCTAssertEqual(desk.given, [Desk.person])
    }

    /// An app that takes the front again is not fought: the front is given back
    /// once, and the watch is over.
    func testAnAppThatTakesTheFrontAgainAfterTheGiveBackIsNotFought() {
        let desk = opening()
        desk.takesItAgain = true
        XCTAssertEqual(desk.run(), .gaveBack)
        XCTAssertEqual(desk.given, [Desk.person], "one give-back, not one for every time it comes back")
        XCTAssertEqual(desk.front, Desk.opened, "left where the app put itself")
        XCTAssertEqual(desk.looks, 6, "no look after the move")
    }

    /// A blank moment is no choice (a front read that names no app).
    func testABlankMomentBeforeTheAppComesForwardIsNoChoice() {
        let desk = opening()
        desk.at(0.1) { $0.front = nil }
        XCTAssertEqual(desk.run(), .gaveBack)
        XCTAssertEqual(desk.given, [Desk.person])
    }

    // MARK: - The bound

    func testAnAppThatNeverTakesTheFrontIsWatchedOnlyUntilTheBound() {
        let desk = Desk()
        XCTAssertEqual(desk.run(), .timedOut)
        XCTAssertEqual(desk.given, [])
        XCTAssertGreaterThanOrEqual(desk.clock, OpenBehindWatch.seconds - 1e-9)
        XCTAssertLessThan(desk.clock, OpenBehindWatch.seconds + OpenBehindWatch.lookEverySeconds, "the watch ends at the bound")
        let looks = (OpenBehindWatch.seconds / OpenBehindWatch.lookEverySeconds).rounded()
        XCTAssertTrue((Int(looks)...(Int(looks) + 1)).contains(desk.looks), "\(desk.looks) looks")
    }

    /// Later than the bound, a person's own switch to the app cannot be told from
    /// the app's: it is left where it is.
    func testAnAppThatTakesTheFrontOnlyAfterTheBoundIsLeftAlone() {
        let desk = opening(takesTheFrontAt: OpenBehindWatch.seconds + 0.2)
        XCTAssertEqual(desk.run(), .timedOut)
        XCTAssertEqual(desk.given, [])
        XCTAssertEqual(desk.front, Desk.person, "the watch was over before the app came forward")
    }

    func testTheBoundIsAShortWhileAfterTheOpen() {
        XCTAssertGreaterThanOrEqual(OpenBehindWatch.seconds, 10 * OpenBehindWatch.lookEverySeconds, "room beyond the first look, which found the app in every measured run")
        XCTAssertLessThanOrEqual(OpenBehindWatch.seconds, 2, "short: a delayed launch is watched for 10 s")
    }

    /// The reads before the move can take long; the bound holds at the move too.
    func testTheBoundIsLookedAtAgainBeforeTheGiveBack() {
        let desk = opening()
        desk.atLook(6) { $0.clock = 5 }
        XCTAssertEqual(desk.run(), .timedOut)
        XCTAssertEqual(desk.given, [])
    }

    // MARK: - Nothing to give back

    /// The person is in the app that was opened: it took nothing from them, and
    /// there is no other app to give back to. Not even a look.
    func testAnAppThePersonAlreadyHasInFrontIsNotWatched() {
        let desk = Desk()
        desk.original = Desk.opened
        desk.front = Desk.opened
        XCTAssertEqual(desk.run(), .stopped)
        XCTAssertEqual(desk.given, [])
        XCTAssertEqual(desk.looks, 0)
        XCTAssertEqual(desk.clock, 0)
    }

    /// The recheck right before the move finds the person's app in front again —
    /// the opened app let go by itself: nothing is moved, and the watch goes on
    /// until the bound, since the app may take the front once more.
    func testAnAppThatLeavesTheFrontBeforeTheMoveIsNotGivenBackOver() {
        let desk = opening()
        desk.atLook(6) { $0.front = Desk.person }
        XCTAssertEqual(desk.run(), .timedOut)
        XCTAssertEqual(desk.given, [])
    }

    func testAnAppThatLeavesAndComesForwardAgainWithinTheBoundGoesBackOnceThen() {
        let desk = opening()
        desk.atLook(6) { $0.front = Desk.person }
        desk.at(0.6) { $0.front = Desk.opened }
        XCTAssertEqual(desk.run(), .gaveBack)
        XCTAssertEqual(desk.given, [Desk.person], "one give-back")
        XCTAssertEqual(desk.clock, 0.6, accuracy: 1e-9)
    }

    // MARK: - What takes the watch's say

    /// The person quit the app they had: giving it back would open it again.
    func testAnAppThePersonQuitIsNotOpenedAgain() {
        let desk = opening()
        desk.at(0.1) { $0.personAlive = false }
        XCTAssertEqual(desk.run(), .stopped)
        XCTAssertEqual(desk.given, [])
    }

    /// The nothing-given result of each interruption, both ways it can come: before
    /// the app is in front, and in the moment between the look that finds it there
    /// and the move — the sixth look, which is the recheck.
    private func assertNothingIsGivenBack(after interruption: Interruption, file: StaticString = #filePath, line: UInt = #line) {
        let early = opening()
        early.at(0.1) { interruption.apply(to: $0) }
        XCTAssertEqual(early.run(), .stopped, "\(interruption) before the app came forward", file: file, line: line)
        XCTAssertEqual(early.given, [], "\(interruption) before the app came forward", file: file, line: line)
        XCTAssertLessThan(early.clock, 0.2, "the watch was over before the app came forward", file: file, line: line)

        let late = opening()
        late.atLook(6) { interruption.apply(to: $0) }
        XCTAssertEqual(late.run(), .stopped, "\(interruption) right before the move", file: file, line: line)
        XCTAssertEqual(late.given, [], "\(interruption) right before the move", file: file, line: line)
        XCTAssertEqual(late.looks, 6, "the recheck was the last look", file: file, line: line)
    }

    private enum Interruption {
        case personPressed
        case commandHeld
        case thirdAppCameForward
        case operatorStopped
        case operatorStoppedAndResumed
        case newerOpenBegan
        case helperActivatedAnApp

        func apply(to desk: Desk) {
            switch self {
            case .personPressed: desk.pressedAt = desk.clock
            case .commandHeld: desk.modifiers = [.maskCommand]
            case .thirdAppCameForward: desk.front = Desk.other
            case .operatorStopped: desk.ledger = nil
            case .operatorStoppedAndResumed: desk.ledger = 8
            case .newerOpenBegan: _ = desk.epoch.begin(stopRevision: desk.ledger)
            case .helperActivatedAnApp: desk.epoch.advance()
            }
        }
    }

    func testAPersonsPressLeavesTheFrontWhereTheyPutIt() {
        assertNothingIsGivenBack(after: .personPressed)
    }

    func testCommandHeldLeavesTheFrontAlone() {
        assertNothingIsGivenBack(after: .commandHeld)
    }

    func testAThirdAppComingForwardLeavesTheFrontAlone() {
        assertNothingIsGivenBack(after: .thirdAppCameForward)
    }

    func testAnOperatorStopGivesNothingBack() {
        assertNothingIsGivenBack(after: .operatorStopped)
        assertNothingIsGivenBack(after: .operatorStoppedAndResumed)
    }

    func testANewerOpenTakesTheSayFromTheOlderWatch() {
        assertNothingIsGivenBack(after: .newerOpenBegan)
    }

    func testADeliberateActivationByTheHelperGivesNothingBack() {
        assertNothingIsGivenBack(after: .helperActivatedAnApp)
    }

    /// The ledger stood stopped when the open began: that watch never had a say.
    func testAnOpenBegunWhileTheOperatorStandsStoppedGivesNothing() {
        let desk = opening()
        desk.ledger = nil
        XCTAssertEqual(desk.run(), .stopped)
        XCTAssertEqual(desk.given, [])
        XCTAssertEqual(desk.clock, 0, "it ended at the first look")
    }

    // MARK: - Where the helper wires it

    private func helperSource() throws -> String {
        let packageRoot = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
        return try String(
            contentsOf: packageRoot.appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift"),
            encoding: .utf8
        )
    }

    private func slice(_ source: String, from start: String, to end: String) throws -> String {
        let begin = try XCTUnwrap(source.range(of: start), start)
        let stop = try XCTUnwrap(source.range(of: end, range: begin.upperBound..<source.endIndex), end)
        return String(source[begin.lowerBound..<stop.lowerBound])
    }

    /// Each place the helper brings an app or window forward on purpose tells the
    /// watches first: one that saw the front change before it was told would give
    /// the person's app back over the helper's own move.
    func testEveryDeliberateMoveOfTheFrontTellsTheWatchesBeforeItMoves() throws {
        let source = try helperSource()
        let sites: [(name: String, from: String, to: String, move: String)] = [
            ("the activate verb", "static func activate(app: AppDescriptor) throws -> [String: Any] {", "static func open(params:", "app.app.activate("),
            ("a window put back for an act", "func restoreWindow(_ change: () -> Void) throws {", "/// Whether anything reached the app", "change()"),
            ("a borrow's give-back", "private func giveFrontBack(before: pid_t?, raised: pid_t?) {", "/// Put the pointer back if this request moved it", "app.activate(options: [])"),
            ("a window's focus action", "case .focus:", "case .move:", "NSRunningApplication(processIdentifier: pid)?.activate("),
        ]
        for site in sites {
            let body = try slice(source, from: site.from, to: site.to)
            let tells = try XCTUnwrap(body.range(of: "frontEpoch.advance()"), site.name)
            let moves = try XCTUnwrap(body.range(of: site.move), site.name)
            XCTAssertLessThan(tells.lowerBound, moves.lowerBound, "\(site.name): the watches are told before the move")
        }
        // A restore the stop refused moved nothing, and none goes on for a
        // request the person took the hand from: both are asked first.
        let restore = try slice(source, from: "func restoreWindow(_ change: () -> Void) throws {", to: "/// Whether anything reached the app")
        let tells = try XCTUnwrap(restore.range(of: "frontEpoch.advance()"))
        for asked in ["try requireInput()", "try OperatorHandHost.refuseALostHold()"] {
            XCTAssertLessThan(try XCTUnwrap(restore.range(of: asked), asked).lowerBound, tells.lowerBound, asked)
        }
    }

    /// Bringing a window up posts nothing, and still takes what the person has in
    /// front of them: it waits for their pause like an act of the shared hand. Its
    /// answer comes once the app is in front: the next act may name none.
    func testAWindowComesUpOnlyOnceThePersonPausesAndIsInFrontWhenTheAnswerComes() throws {
        let focus: [String: JSONValue] = ["action": .string("focus"), "windowId": .number(7)]
        XCTAssertTrue(Provider.takesTheFront(method: "activateApp", params: ["app": .string("Fixture")]))
        XCTAssertTrue(Provider.takesTheFront(method: "windowAction", params: focus))
        XCTAssertFalse(Provider.takesTheFront(method: "windowAction", params: ["action": .string("move"), "windowId": .number(7)]))
        XCTAssertFalse(Provider.takesTheFront(method: "launchApp", params: ["app": .string("Fixture")]))

        let source = try helperSource()
        let own = try slice(source, from: "guard shared else {", to: "try DesktopBorrowHost.waitForThePerson()\n            RequestContext.current.asksThePerson = true")
        let waits = try XCTUnwrap(own.range(of: "if Self.takesTheFront(method: method, params: params) { try DesktopBorrowHost.waitForThePerson() }"))
        XCTAssertLessThan(waits.lowerBound, try XCTUnwrap(own.range(of: "try dispatch(method: method, params: params)")).lowerBound)
        let raise = try slice(source, from: "case .focus:", to: "case .move:")
        let raises = try XCTUnwrap(raise.range(of: "try perform(element, kAXRaiseAction as String)"))
        let settles = try XCTUnwrap(raise.range(of: "inFront = raiseSettled(pid, timeout: DesktopApps.settleTimeoutSeconds)"))
        XCTAssertLessThan(raises.lowerBound, settles.lowerBound)
        // As with activate: as long a wait, and the agent then knows what is in front.
        XCTAssertLessThan(settles.lowerBound, try XCTUnwrap(raise.range(of: "if inFront == true { DesktopBorrowHost.namedTheFront(agent: RequestContext.current.agent) }")).lowerBound)
    }

    func testALaunchAndEveryOpenBeginTheirWatchOnWhatHoldsFromTheirOwnStart() throws {
        let source = try helperSource()
        let launch = try slice(source, from: "static func launch(params: [String: JSONValue], running: [AppDescriptor])", to: "/// How long an app is watched")
        let open = try slice(source, from: "static func open(params: [String: JSONValue], running: [AppDescriptor])", to: "private enum DesktopWindows {")
        XCTAssertTrue(launch.contains("beginMovingTheFront()"))
        XCTAssertEqual(open.components(separatedBy: "beginMovingTheFront()").count - 1, 2, "an open with an app, and one behind with the system's handler")
        XCTAssertEqual(open.components(separatedBy: "frontEpoch.advance()").count - 1, 1, "an open in front with the system's handler has no watch, and still takes the older ones' say")
    }

    /// The front the person had is read live, as the helper's requests read it:
    /// the workspace's value is as old as the main run loop's last turn.
    func testTheWatchesAndTheirOpensReadTheFrontLive() throws {
        let source = try helperSource()
        let apps = try slice(source, from: "private enum DesktopApps {", to: "private enum DesktopWindows {")
        XCTAssertFalse(apps.contains("frontmostApplication"), "no read of the workspace's front app in a launch, an open or a watch")
        XCTAssertTrue(apps.contains("front: { frontPidNow() }"))
    }

    func testARunningAppIsWatchedByTheShortPolicyAndAFreshLaunchKeepsTheLaunchPolicy() throws {
        let source = try helperSource()
        let open = try slice(source, from: "static func open(params: [String: JSONValue], running: [AppDescriptor])", to: "private enum DesktopWindows {")
        let running = try XCTUnwrap(open.range(of: "if wasRunning {"))
        let short = try XCTUnwrap(open.range(of: "keepInFrontAfterOpen(front"))
        let launch = try XCTUnwrap(open.range(of: "keepInFront(front"))
        XCTAssertLessThan(running.lowerBound, short.lowerBound)
        XCTAssertLessThan(short.lowerBound, launch.lowerBound, "the app that was not running keeps the launch watch")
        XCTAssertEqual(open.components(separatedBy: "keepInFrontAfterOpen(front").count - 1, 2, "with an app that was running, and the system's handler")
        XCTAssertEqual(open.components(separatedBy: "keepInFront(front").count - 1, 1, "only the fresh launch")
    }

    /// An open answers as fast as it did: the short watch runs beside it, and
    /// nothing in the open waits.
    func testTheShortWatchRunsBesideTheOpenAndNoOpenSleeps() throws {
        let source = try helperSource()
        let open = try slice(source, from: "static func open(params: [String: JSONValue], running: [AppDescriptor])", to: "private enum DesktopWindows {")
        XCTAssertFalse(open.contains("sleep("), "no fixed wait in an open")
        let beside = try slice(source, from: "private static func keepInFrontAfterOpen(", to: "/// The buttons going down")
        XCTAssertTrue(beside.contains("DispatchQueue.global(qos: .userInitiated).async {"), "the watch is not on the request's thread")
        XCTAssertTrue(beside.contains("superseded: { frontWatchSuperseded(standing) }"))
        XCTAssertTrue(beside.contains("personChose: { personChose(since: openedAt) }"))
    }

    /// Every place the helper activates an app, raises a window or opens
    /// something that comes up has told the watches within the lines before it
    /// (`frontEpoch.advance()`, or an open's `beginMovingTheFront()`), or goes
    /// through `restoreWindow`, which does. The few that do not are named here
    /// with the reason; a new one fails this until it is wired or named.
    func testNoPlaceThatMovesTheFrontLeavesTheWatchesUntold() throws {
        let lines = try helperSource().components(separatedBy: "\n")
        let moves = [".activate(", "kAXRaiseAction", "NSWorkspace.shared.open(", ".openApplication(", ".unhide()"]
        let elsewhere: [String: String] = [
            "let answer = try DesktopApps.activate(app: app)": "the verb's call: `DesktopApps.activate` tells the watches first",
            "_ = front.activate(options: [])": "a watch's own give-back: telling the watches would take its own say",
            "NSApp.activate(ignoringOtherApps: true)": "the permission window, a process of its own (`runPermissionCheck`) that holds no watch",
            "NSWorkspace.shared.open(url)": "System Settings, from that same permission window",
        ]
        var found = 0
        var named = Set<String>()
        for (at, line) in lines.enumerated() {
            let text = line.trimmingCharacters(in: .whitespaces)
            guard !text.hasPrefix("//"), !text.contains("NSLayoutConstraint"),
                  moves.contains(where: { text.contains($0) }) else { continue }
            found += 1
            if elsewhere[text] != nil {
                named.insert(text)
                continue
            }
            let before = lines[max(0, at - 12)..<at].joined(separator: "\n")
            let told = text.contains("restoreWindow {") || before.contains("frontEpoch.advance()") || before.contains("beginMovingTheFront()")
            XCTAssertTrue(told, "line \(at + 1) of main.swift moves the front and tells the watches nothing first: \(text)")
        }
        XCTAssertGreaterThanOrEqual(found, 16, "the places that move the front were found")
        XCTAssertEqual(named, Set(elsewhere.keys), "a place named here as left alone is gone: take it out of the list")
    }
}
