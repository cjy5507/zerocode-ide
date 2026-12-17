import Foundation

/// What an Accessibility text replacement actually did, judged from the two
/// facts the caller has: whether the `AXValue` set call succeeded, and what the
/// field holds afterwards.
///
/// The judgement exists because a field is allowed to consume what it is
/// given. A terminal's key sink drains every insert to the pty and clears
/// itself; an autocomplete rewrites; a formatter re-spaces. Reading such a
/// field back after a successful set does not return the text — and treating
/// that as "the accessibility road was unavailable" made the caller type the
/// same text again through synthetic keystrokes. 2026-09-10, a ZeroCode
/// terminal pane: `type-text "echo abc"` landed as `echo abcecho abc`, and
/// `paste-text` fell through to a clipboard paste the same way.
///
/// The Windows provider already judged this through the shared Rust core
/// (`computer_use_protocol::text_field::replace_selection`): a write that
/// succeeded is `Applied` whatever the readback says, with `value_mismatch`
/// or `readback_unsupported` as the unverified reason. This is that judgement
/// in Swift, same vocabulary, so both platforms report one way.
public enum TextReplaceOutcome: Equatable {
    /// The value could not be written through Accessibility (not settable, no
    /// value to read, or the set call failed). Synthetic keystrokes are the
    /// honest fallback: nothing has landed yet.
    case unavailable
    /// Written, and the field reads back exactly the composed value.
    case verified
    /// Written — the set call succeeded — but the field now holds something
    /// else (`readback`). The text landed once and the field did something
    /// with it; typing it again would be a second copy.
    case valueMismatch(readback: String)
    /// Written, but the field could not be read back at all. The text landed;
    /// only the confirmation is missing.
    case readbackUnsupported
    /// Typed, and after the settle the field still reads what it read before:
    /// the keys may not have reached it. Look before typing again.
    case unchanged

    /// `setSucceeded` is the `AXUIElementSetAttributeValue` result; `expected`
    /// is the whole composed value the caller wrote; `readback` is the value
    /// read after the set (`nil` when the read itself failed).
    public static func judge(setSucceeded: Bool, expected: String, readback: String?) -> TextReplaceOutcome {
        guard setSucceeded else { return .unavailable }
        guard let readback else { return .readbackUnsupported }
        return readback == expected ? .verified : .valueMismatch(readback: readback)
    }

    public static func judge(setSucceeded: Bool, expected: String, settled: SettledReadback) -> TextReplaceOutcome {
        guard setSucceeded else { return .unavailable }
        if settled.aborted {
            return .valueMismatch(readback: "")
        }
        return judge(setSucceeded: true, expected: expected, readback: settled.value)
    }

    /// Keys typed into a field, read back after the settle — the shared Rust
    /// core's `text_field::judge_typed`, run against the same case table
    /// (`computer_use_protocol/cases/typed_landing.tsv`). A field that held
    /// nothing and holds nothing again consumed the keys or never got them (a
    /// terminal's key sink clears itself): that is not called unchanged.
    public static func judgeTyped(before: String, expected: String, after: String?) -> TextReplaceOutcome {
        guard let after else { return .readbackUnsupported }
        if after == expected { return .verified }
        if after == before { return before.isEmpty ? .readbackUnsupported : .unchanged }
        return .valueMismatch(readback: after)
    }

    public static func judgeTyped(before: String, expected: String, settled: SettledReadback) -> TextReplaceOutcome {
        if settled.aborted {
            return .valueMismatch(readback: "")
        }
        return judgeTyped(before: before, expected: expected, after: settled.value)
    }

    /// Whether the caller may still fall back to typing the text: only when
    /// nothing landed.
    public var allowsSyntheticFallback: Bool {
        self == .unavailable
    }

    /// The unverified reason the action report carries — the shared core's
    /// spelling (`value_mismatch`, `readback_unsupported`); `nil` when the
    /// outcome is verified or nothing landed.
    public var unverifiedReason: String? {
        switch self {
        case .unavailable, .verified: return nil
        case .valueMismatch: return "value_mismatch"
        case .readbackUnsupported: return "readback_unsupported"
        case .unchanged: return "value_unchanged"
        }
    }

    public struct SettledPoll<Value> {
        public let value: Value?
        public let focusLost: Bool
        public let windowChanged: Bool
        public let cancelled: Bool

        public var aborted: Bool {
            focusLost || windowChanged || cancelled
        }

        public init(value: Value?, focusLost: Bool, windowChanged: Bool, cancelled: Bool) {
            self.value = value
            self.focusLost = focusLost
            self.windowChanged = windowChanged
            self.cancelled = cancelled
        }
    }

    public struct SettledReadback: Equatable {
        public let value: String?
        public let focusLost: Bool
        public let windowChanged: Bool
        public let cancelled: Bool

        public var aborted: Bool {
            focusLost || windowChanged || cancelled
        }

        public init(value: String?, focusLost: Bool, windowChanged: Bool, cancelled: Bool) {
            self.value = value
            self.focusLost = focusLost
            self.windowChanged = windowChanged
            self.cancelled = cancelled
        }
    }

    /// Bounded, monotonic, cancellation-aware polling shared by value readback
    /// paths. Time spent inside `read` and checks counts toward `settleMs` and
    /// `deadlineMs`. Whenever focus moves, the window changes, or the request
    /// is cancelled, `value` is cleared to `nil` so verification cannot pass
    /// even if the final read happened to match. A read that finishes out of
    /// budget never marks verified.
    public static func settlePoll<Value>(
        settleMs: Int,
        pollMs: Int,
        deadlineMs: Int? = nil,
        read: () -> Value?,
        matches: (Value?) -> Bool,
        isSameFocus: () -> Bool = { true },
        isWindowValid: () -> Bool = { true },
        isCancelled: () -> Bool = { false },
        nowMs: () -> Int = { Int(HostUptimeClock().nowNs() / 1_000_000) },
        sleepMs: (Int) -> Void = { ms in
            if ms > 0 {
                SemaphoreSleeper().sleep(untilNs: HostUptimeClock().nowNs() &+ UInt64(ms) * 1_000_000)
            }
        }
    ) -> SettledPoll<Value> {
        func abortIfNeeded() -> SettledPoll<Value>? {
            if isCancelled() {
                return SettledPoll(value: nil, focusLost: false, windowChanged: false, cancelled: true)
            }
            if !isWindowValid() {
                return SettledPoll(value: nil, focusLost: false, windowChanged: true, cancelled: false)
            }
            if !isSameFocus() {
                return SettledPoll(value: nil, focusLost: true, windowChanged: false, cancelled: false)
            }
            return nil
        }

        let startMs = nowMs()
        let budgetEndMs = settleMs > 0 ? startMs + settleMs : nil
        func outOfBudget(at now: Int = nowMs()) -> Bool {
            if let deadlineMs, now >= deadlineMs {
                return true
            }
            if let budgetEndMs, now > budgetEndMs {
                return true
            }
            return false
        }

        if let aborted = abortIfNeeded() {
            return aborted
        }
        if let deadlineMs, nowMs() >= deadlineMs {
            return SettledPoll(value: nil, focusLost: false, windowChanged: false, cancelled: false)
        }
        var current = read()
        if let aborted = abortIfNeeded() {
            return aborted
        }
        if outOfBudget() {
            return SettledPoll(
                value: matches(current) ? nil : current,
                focusLost: false,
                windowChanged: false,
                cancelled: false
            )
        }
        if matches(current) || settleMs <= 0 || pollMs <= 0 {
            return SettledPoll(value: current, focusLost: false, windowChanged: false, cancelled: false)
        }
        var sleptMs = 0
        while !matches(current) {
            let now = nowMs()
            let elapsedMs = max(0, now - startMs)
            let spentMs = max(sleptMs, elapsedMs)
            var remainingMs = settleMs - spentMs
            if let deadlineMs {
                remainingMs = min(remainingMs, deadlineMs - now)
            }
            guard remainingMs > 0 else { break }
            if let aborted = abortIfNeeded() {
                return aborted
            }
            let step = min(pollMs, remainingMs)
            sleepMs(step)
            sleptMs += step
            if let aborted = abortIfNeeded() {
                return aborted
            }
            if let deadlineMs, nowMs() >= deadlineMs {
                return SettledPoll(value: nil, focusLost: false, windowChanged: false, cancelled: false)
            }
            current = read()
            if let aborted = abortIfNeeded() {
                return aborted
            }
            if outOfBudget() {
                return SettledPoll(
                    value: matches(current) ? nil : current,
                    focusLost: false,
                    windowChanged: false,
                    cancelled: false
                )
            }
        }
        return SettledPoll(value: current, focusLost: false, windowChanged: false, cancelled: false)
    }

    /// Poll `readback` for up to `settleMs` on the very same AX element and
    /// pinned window, halting if focus moves (even to another field with the
    /// same text), the window changes, or the request is cancelled/stopped.
    public static func settleReadback(
        expected: String,
        settleMs: Int,
        pollMs: Int,
        deadlineMs: Int? = nil,
        readback: () -> String?,
        isSameFocus: () -> Bool = { true },
        isWindowValid: () -> Bool = { true },
        isCancelled: () -> Bool = { false },
        nowMs: () -> Int = { Int(HostUptimeClock().nowNs() / 1_000_000) },
        sleepMs: (Int) -> Void = { ms in
            if ms > 0 {
                SemaphoreSleeper().sleep(untilNs: HostUptimeClock().nowNs() &+ UInt64(ms) * 1_000_000)
            }
        }
    ) -> SettledReadback {
        let settled = settlePoll(
            settleMs: settleMs,
            pollMs: pollMs,
            deadlineMs: deadlineMs,
            read: readback,
            matches: { $0 == expected },
            isSameFocus: isSameFocus,
            isWindowValid: isWindowValid,
            isCancelled: isCancelled,
            nowMs: nowMs,
            sleepMs: sleepMs
        )
        return SettledReadback(
            value: settled.value,
            focusLost: settled.focusLost,
            windowChanged: settled.windowChanged,
            cancelled: settled.cancelled
        )
    }

    public enum PostWriteReceiptFailure: String, Equatable, Sendable {
        case windowChanged = "window_changed"
        case secretField = "secret_field"
        case focusChanged = "focus_changed"
        case deadlineExpired = "readback_unsupported"
        case cancelled = "value_mismatch"
    }

    public struct AppliedReceiptDecision<Proof> {
        public let isVerified: Bool
        public let downgradeReason: PostWriteReceiptFailure?
        public let downgradeExpected: String?
        public let downgradeActualPreview: String?
        public let allowsSyntheticFallback: Bool
        public let proof: Proof?

        public var unverifiedReason: String? {
            downgradeReason?.rawValue
        }
    }

    /// Finalizes an `AXReplaceSelection` `.applied` receipt after readback and
    /// any guarded proof preparation. Preserves unverified receipts as-is,
    /// rejects verified receipts if focus/window/secret/deadline/cancellation
    /// fails before or during proof generation, suppresses proof on failure,
    /// and never allows synthetic fallback or leaked previews.
    public static func finalizeAppliedReceipt<Proof>(
        initiallyVerified: Bool,
        expected: String,
        hidden: Bool = false,
        requestProof: Bool,
        isWindowValid: () -> Bool,
        isSameFocus: () -> Bool,
        isSecret: () -> Bool = { false },
        isWithinDeadline: () -> Bool = { true },
        isCancelled: () -> Bool,
        prepareProof: () -> Proof?
    ) -> AppliedReceiptDecision<Proof> {
        guard initiallyVerified else {
            return AppliedReceiptDecision(
                isVerified: false,
                downgradeReason: nil,
                downgradeExpected: nil,
                downgradeActualPreview: nil,
                allowsSyntheticFallback: false,
                proof: nil
            )
        }
        func checkFailure() -> PostWriteReceiptFailure? {
            if isCancelled() {
                return .cancelled
            }
            if !isWithinDeadline() {
                return .deadlineExpired
            }
            if !isWindowValid() {
                return .windowChanged
            }
            if isSecret() {
                return .secretField
            }
            if !isSameFocus() {
                return .focusChanged
            }
            return nil
        }
        if let failure = checkFailure() {
            return AppliedReceiptDecision(
                isVerified: false,
                downgradeReason: failure,
                downgradeExpected: (hidden || failure == .secretField) ? nil : expected,
                downgradeActualPreview: nil,
                allowsSyntheticFallback: false,
                proof: nil
            )
        }
        guard requestProof else {
            return AppliedReceiptDecision(
                isVerified: true,
                downgradeReason: nil,
                downgradeExpected: nil,
                downgradeActualPreview: nil,
                allowsSyntheticFallback: false,
                proof: nil
            )
        }
        let prepared = prepareProof()
        if let failure = checkFailure() {
            return AppliedReceiptDecision(
                isVerified: false,
                downgradeReason: failure,
                downgradeExpected: (hidden || failure == .secretField) ? nil : expected,
                downgradeActualPreview: nil,
                allowsSyntheticFallback: false,
                proof: nil
            )
        }
        return AppliedReceiptDecision(
            isVerified: true,
            downgradeReason: nil,
            downgradeExpected: nil,
            downgradeActualPreview: nil,
            allowsSyntheticFallback: false,
            proof: prepared
        )
    }
}
