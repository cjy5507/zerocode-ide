import Carbon.HIToolbox
import CoreGraphics
import XCTest
@testable import ZeroCodeComputerUseMacOS
@testable import ZeroCodeComputerUseMacOSCore

/// Typing into a window that shows another computer. Nothing here posts an event:
/// what the hand would post is made and read as such a window reads it.
final class RemoteScreenTests: XCTestCase {
    /// Every character a US keyboard writes, the space among them.
    private let writable = String((0x20...0x7E).map { Character(UnicodeScalar($0)) })

    /// Reads a key by its place alone, and Shift only from a change of the flags
    /// that says which of the two Shift keys it is.
    private struct OtherComputer {
        let writes: (UInt16, Bool) -> String
        private(set) var text = ""
        private var shift = false

        init(writes: @escaping (UInt16, Bool) -> String) { self.writes = writes }

        mutating func hear(_ event: CGEvent) {
            let code = UInt16(event.getIntegerValueField(.keyboardEventKeycode))
            switch event.type {
            case .flagsChanged where code == 56: shift = event.flags.rawValue & UInt64(NX_DEVICELSHIFTKEYMASK) != 0
            case .keyDown: text += writes(code, shift)
            default: break
            }
        }
    }

    /// What the system's own US layout writes for a key of an ANSI keyboard.
    private func usLayout() throws -> (UInt16, Bool) -> String {
        let wanted = [kTISPropertyInputSourceID: "com.apple.keylayout.US"] as CFDictionary
        let found = try XCTUnwrap(TISCreateInputSourceList(wanted, true)?.takeRetainedValue() as? [TISInputSource])
        let property = try XCTUnwrap(TISGetInputSourceProperty(try XCTUnwrap(found.first), kTISPropertyUnicodeKeyLayoutData))
        let data = Unmanaged<CFData>.fromOpaque(property).takeUnretainedValue() as Data
        return { code, shift in
            data.withUnsafeBytes { raw in
                var dead: UInt32 = 0
                var length = 0
                var units = [UniChar](repeating: 0, count: 4)
                UCKeyTranslate(raw.bindMemory(to: UCKeyboardLayout.self).baseAddress, code, UInt16(kUCKeyActionDown),
                               shift ? UInt32(shiftKey >> 8) : 0, 40, OptionBits(kUCKeyTranslateNoDeadKeysBit),
                               &dead, units.count, &length, &units)
                return String(utf16CodeUnits: units, count: length)
            }
        }
    }

    private func events(_ text: String) throws -> [CGEvent] {
        try RemoteScreen.strokes(text).get().flatMap { $0.downs(route: .desktop) + $0.ups(route: .desktop) }
            .map { try CGEventHandPoster().make($0) }
    }

    func testAReaderOfKeyPlacesReadsTheTextAsItWasWritten() throws {
        var other = OtherComputer(writes: try usLayout())
        for event in try events(writable) { other.hear(event) }
        XCTAssertEqual(other.text, writable)
    }

    /// The client can be set to take characters instead of places.
    func testAReaderOfCharactersReadsTheSameText() throws {
        XCTAssertEqual(try RemoteScreen.strokes(writable).get().compactMap(\.letter).joined(), writable)
        let read = try events(writable).filter { $0.type == .keyDown }.map { event in
            var length = 0
            var units = [UniChar](repeating: 0, count: 4)
            event.keyboardGetUnicodeString(maxStringLength: units.count, actualStringLength: &length, unicodeString: &units)
            return String(utf16CodeUnits: units, count: length)
        }.joined()
        XCTAssertEqual(read, writable)
    }

    func testATextIsTypedWholeOrNotAtAll() {
        for (text, left) in [("ls 가나 가", "가나"), ("₩100", "₩"), ("a\tb", "\t"), ("a\nb", "\n"), ("café 🙂", "é🙂")] {
            XCTAssertEqual(RemoteScreen.strokes(text), .failure(.unwritable(left)), text)
        }
        XCTAssertTrue(RemoteScreen.Refusal.unwritable("\t").words.contains(#"writes "\t": nothing was typed"#))
        XCTAssertNoThrow(try RemoteScreen.strokes(String(repeating: "a", count: RemoteScreen.longestText)).get())
        XCTAssertEqual(RemoteScreen.strokes(String(repeating: "a", count: RemoteScreen.longestText + 1)),
                       .failure(.tooLong(RemoteScreen.longestText + 1)))
    }

    func testWhichChordsPasteThere() {
        for chord in ["cmd+v", "Ctrl+V", "command+shift+v", "control+shift+v", "shift+insert", "Shift+Ins"] {
            XCTAssertTrue(RemoteScreen.pastes(chord), chord)
        }
        for chord in ["v", "shift+v", "alt+v", "cmd+c", "ctrl+x", "ctrl+insert", "insert", "return"] {
            XCTAssertFalse(RemoteScreen.pastes(chord), chord)
        }
        for (chord, held) in [("ctrl+v", true), ("Shift+Tab", true), ("alt+f4", true), ("return", false), ("v", false)] {
            XCTAssertEqual(RemoteScreen.holdsAModifier(chord), held, chord)
        }
    }

    /// The client's own dialogs have fields that read what is written into them;
    /// everything else of it shows the other computer. No other app is asked.
    func testWhatOfTheClientIsAnotherComputer() {
        let field = { (role: String?, settable: Bool) in RemoteScreen.takesTheKeys(of: RemoteScreen.bundleId) { (role, settable) } }
        for role in ["AXTextField", "AXSearchField", "AXTextArea", "AXComboBox"] {
            XCTAssertFalse(field(role, true), role)
            XCTAssertTrue(field(role, false), "\(role) that takes no value")
        }
        XCTAssertTrue(field("AXGroup", true))
        XCTAssertTrue(field(nil, true))
        XCTAssertTrue(RemoteScreen.takesTheKeys(of: RemoteScreen.bundleId) { nil }, "a keyboard that cannot be read")
        for other in ["com.example.editor", nil] {
            XCTAssertFalse(RemoteScreen.takesTheKeys(of: other) { XCTFail("the keyboard of another app was read"); return nil })
        }
    }

    /// Keys a gap apart go on for seconds: the person who turns elsewhere, takes the
    /// pointer or holds a shortcut's modifier ends them. Our own Shift does not.
    func testTheTypingGoesOnOnlyWhileThePersonLeavesItAlone() {
        XCTAssertTrue(RemoteScreen.keepsTyping(into: 7, front: 7, busy: nil, held: []))
        XCTAssertTrue(RemoteScreen.keepsTyping(into: 7, front: 7, busy: .typing, held: .maskShift), "our own keys look like typing")
        XCTAssertFalse(RemoteScreen.keepsTyping(into: 7, front: 8, busy: nil, held: []))
        XCTAssertFalse(RemoteScreen.keepsTyping(into: nil, front: nil, busy: nil, held: []), "an app that cannot be read")
        XCTAssertFalse(RemoteScreen.keepsTyping(into: 7, front: 7, busy: .pointing, held: []))
        for held in [CGEventFlags.maskCommand, .maskControl, .maskAlternate] {
            XCTAssertFalse(RemoteScreen.keepsTyping(into: 7, front: 7, busy: .typing, held: [held, .maskShift]))
        }
    }

    /// A keyboard says which of a modifier's two keys is held, and stops saying it
    /// when the key comes up.
    func testAHeldModifierSaysWhichOfItsTwoKeysItIs() throws {
        for (name, flag, bit) in [("shift", CGEventFlags.maskShift, NX_DEVICELSHIFTKEYMASK), ("ctrl", .maskControl, NX_DEVICELCTLKEYMASK),
                                  ("opt", .maskAlternate, NX_DEVICELALTKEYMASK), ("cmd", .maskCommand, NX_DEVICELCMDKEYMASK)] {
            let stroke = try XCTUnwrap(KeyMapKeyboard().chord(key: "a", modifiers: [name]))
            let flags = try (stroke.downs(route: .desktop) + stroke.ups(route: .desktop)).map { try CGEventHandPoster().make($0).flags.rawValue }
            XCTAssertEqual(flags, [flag.rawValue | UInt64(bit), flag.rawValue | UInt64(bit), flag.rawValue | UInt64(bit), 0], name)
        }
    }

    /// Text there is planned before anything is typed and goes as keys; in front
    /// no paste goes there, whichever verb asks for one; behind, no text and no
    /// chord does.
    func testTheHelperTypesKeysThereAndPastesNothing() throws {
        let source = try helperSource()
        let typing = try body(of: "    private func typeWatched(", in: source)
        let plans = try XCTUnwrap(typing.range(of: "background == nil && typesOnAnotherComputer(receiver ?? focus.flatMap(pidAttribute) ?? frontPidNow())\n            ? try RemoteScreen.strokes(text)"))
        let types = try XCTUnwrap(typing.range(of: "} else if let keys {\n                try Input.typeKeys(keys, pid: pid)\n"))
        XCTAssertLessThan(plans.lowerBound, types.lowerBound)
        for (verb, asks) in [("pressKey(params:", "key, pid: snapshot.app.pid"), ("hotkey(params:", "key, pid: snapshot.app.pid"),
                             ("pasteText(params:", "\"cmd+v\", pid: snapshot.app.pid"), ("gateDesktopChord(_ key:", "key, pid: receiver")] {
            let verb = try body(of: "    private func " + verb, in: source)
            let refuses = try XCTUnwrap(verb.range(of: "try refuseAPasteElsewhere(\(asks))"))
            XCTAssertLessThan(refuses.lowerBound, try XCTUnwrap(verb.range(of: "gateSecretEntry(")).lowerBound)
        }
        let behind = try body(of: "    private func backgroundTypeText(", in: source)
        let refuses = try XCTUnwrap(behind.range(of: "guard !typesOnAnotherComputer(snapshot.app.pid) else {"))
        XCTAssertLessThan(refuses.lowerBound, try XCTUnwrap(behind.range(of: "TextInput.replaceSelection(")).lowerBound)
        let key = try body(of: "    private func backgroundKey(", in: source)
        let holds = try XCTUnwrap(key.range(of: "guard !RemoteScreen.holdsAModifier(key) || !typesOnAnotherComputer(snapshot.app.pid) else {"))
        XCTAssertLessThan(holds.lowerBound, try XCTUnwrap(key.range(of: "Input.windowKey(")).lowerBound)
        XCTAssertLessThan(try XCTUnwrap(key.range(of: "try requireBackgroundWindow(snapshot)")).lowerBound, holds.lowerBound, "in front the person may be at work there")
    }

    /// Every key asks whether it may go, the first one too, and asks of the app the
    /// text is for, not of the one that happens to be in front, and of the window the
    /// first one went to. Before that one a busy person is waited for, as before any
    /// other act.
    func testEveryKeyOfATextAsksFirst() throws {
        let keys = try body(of: "    static func typeKeys(", in: try helperSource())
        XCTAssertTrue(keys.contains("let app = pid > 0 ? pid : frontPidNow()\n"))
        XCTAssertTrue(keys.contains("copyElement(AXUIElementCreateApplication($0), kAXFocusedWindowAttribute as String)"))
        XCTAssertTrue(keys.contains("try RequestContext.current.askThePersonIfFirst()\n        let first = window()\n        for (typed, stroke) in strokes.enumerated() {"))
        let waits = try XCTUnwrap(keys.range(of: "if typed > 0 { try OperatorHandHost.sleep(nanoseconds: MirroredPhoneHand.keyGapNanoseconds) }\n            guard RemoteScreen.keepsTyping("))
        let looks = try XCTUnwrap(keys.range(of: "into: app, front: frontPidNow(),\n                busy: DesktopBorrow.busy(DesktopBorrowHost.reading()), held: CGEventSource.flagsState(.hidSystemState)\n            ), window() == first else {"))
        let presses = try XCTUnwrap(keys.range(of: "for press in stroke.downs(route: route)"))
        XCTAssertLessThan(waits.lowerBound, looks.lowerBound)
        XCTAssertLessThan(looks.lowerBound, presses.lowerBound)
    }

    private func helperSource() throws -> String {
        let package = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        return try String(contentsOf: package.appendingPathComponent("Sources/ZeroCodeComputerUseMacOS/main.swift"), encoding: .utf8)
    }

    /// One function's text: from its signature to the brace that closes it.
    private func body(of function: String, in source: String) throws -> Substring {
        let start = try XCTUnwrap(source.range(of: function), function)
        let end = try XCTUnwrap(source.range(of: "\n    }\n", range: start.upperBound..<source.endIndex), function)
        return source[start.upperBound..<end.lowerBound]
    }
}
