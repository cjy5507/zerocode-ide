import CoreGraphics
import Foundation

/// Microsoft's remote desktop client shows another computer and hands it the keys
/// that go down, not what an event says they write: a character on key code 0
/// lands there as `a` (Hammerspoon #2881, KeePassXC #3080). So text goes there as
/// the keys of a US keyboard, Shift among them.
public enum RemoteScreen {
    public static let bundleId = "com.microsoft.rdc.macos"

    /// What one request types, a person's typing gap apart, well within its time.
    public static let longestText = 1_000

    public enum Refusal: Error, Equatable, Sendable {
        /// Characters no key of a US keyboard writes; a Tab and a line break are
        /// keys that do something, not characters of a text.
        case unwritable(String)
        case tooLong(Int)

        public var words: String {
            switch self {
            case let .unwritable(characters):
                return "this window shows another computer, which takes text as the keys of a US keyboard, and none of them writes \(characters.debugDescription): nothing was typed. A Tab or a Return is a press-key of its own"
            case let .tooLong(count):
                return "this window shows another computer, which takes text as keys: at most \(longestText) characters at a time, not \(count); nothing was typed"
            }
        }
    }

    /// The text as chords, each key with its Shift and with the character it
    /// stands for, which a client set to read characters takes. Nothing is planned
    /// for a text that cannot be typed whole.
    public static func strokes(_ text: String) -> Result<[KeyChordStroke], Refusal> {
        guard text.count <= longestText else { return .failure(.tooLong(text.count)) }
        let shift = KeyChordStroke.Modifier(code: 56, flag: CGEventFlags.maskShift.rawValue)
        var strokes: [KeyChordStroke] = []
        var unwritable = ""
        for character in text {
            guard character.isASCII, let key = PhoneTyping.keysFor(character)?.1.first else {
                if !unwritable.contains(character) { unwritable.append(character) }
                continue
            }
            var stroke = KeyChordStroke(key: key.code, modifiers: key.shift ? [shift] : [])
            stroke.letter = String(character)
            strokes.append(stroke)
        }
        return unwritable.isEmpty ? .success(strokes) : .failure(.unwritable(unwritable))
    }

    /// Whether an app's keys go to another computer: it is the client, and its
    /// keyboard is on no text field of its own. `readField` tells the role of what
    /// the keyboard is on and whether its value can be set, and is asked of the
    /// client alone; what cannot be read is taken for the other computer's screen.
    public static func takesTheKeys(of bundleId: String?, readField: () -> (role: String?, isSettable: Bool)?) -> Bool {
        guard bundleId == Self.bundleId else { return false }
        guard let field = readField(), field.isSettable, let role = field.role else { return true }
        return !MarkPin.textEntryRoles.contains(role) && role != "AXComboBox"
    }

    /// Whether the next key of a text may go down: its app still has the keyboard,
    /// and the person has neither taken the pointer nor begun a shortcut, which the
    /// text would finish for them. Shift is left out: the text holds it itself.
    public static func keepsTyping(into app: Int32?, front: Int32?, busy: DesktopBorrow.Busy?, held: CGEventFlags) -> Bool {
        front != nil && front == app && busy != .pointing
            && held.isDisjoint(with: [.maskCommand, .maskControl, .maskAlternate])
    }

    public static let behindWords = "this window shows another computer: text and chords reach it only while it is in front (--foreground); nothing was sent"

    /// Whether the chord holds a modifier. Behind the person an event does not say
    /// which of that modifier's two keys is down, and in front such a chord lost it.
    public static func holdsAModifier(_ chord: String) -> Bool {
        chord.lowercased().split(separator: "+").contains { KeyboardInputSafety.modifierKind(String($0)) != nil }
    }

    /// Whether the chord pastes there. The other computer is handed this Mac's
    /// clipboard as the window comes to the front, not as something is copied: a
    /// paste can write what was copied before that.
    public static func pastes(_ chord: String) -> Bool {
        let parts = chord.lowercased().split(separator: "+").map(String.init)
        let held = parts.compactMap(KeyboardInputSafety.modifierKind)
        return parts.contains(KeyboardInputSafety.pasteKey) && (held.contains(.command) || held.contains(.control))
            || held.contains(.shift) && (parts.contains("insert") || parts.contains("ins"))
    }

    public static let pasteWords = "this window shows another computer, which gets this Mac's clipboard only as the window comes to the front: a paste could write an older text, so nothing was sent. type-text types letters, digits and signs there as the keys of a US keyboard: that computer's keyboard has to be in English. Look at what arrived"
}
