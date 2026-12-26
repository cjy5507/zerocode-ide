import Foundation

/// The kinds a person confirms, in the order the window's table names them
/// (docs/design/computer-use-full-operator.md §1.5). The words come with
/// every guarded request from the window — the table lives there, once.
public let confirmKindOrder = ["payment", "transfer", "delete"]

/// Which kind a control's label answers to under the given words, if any: a
/// fragment of it folded as the window folds one (`guarded::folded`) - small
/// letters, a line's end or a hyphen one space, two spaces at both ends, and a
/// charger ("충전기") no top-up (`guarded::CHARGERS`) - and the first kind in the
/// order that matches. Of several controls' (`ConfirmationTarget.apart`), each
/// is a label too.
public func confirmKind(of label: String?, words: [String: [String]]) -> String? {
    guard let label, !label.isEmpty else { return nil }
    let shown = ([label] + label.components(separatedBy: ConfirmationTarget.apart)).map { one in
        ("  " + one.lowercased().split { !$0.isLetter && !$0.isNumber }.joined(separator: " ") + "  ")
            .replacingOccurrences(of: "충전(?=기|식|지 |소|선 |용|케이블)", with: "", options: .regularExpression)
    }
    return confirmKindOrder.first { kind in
        (words[kind] ?? []).contains { word in !word.isEmpty && shown.contains { $0.contains(word.lowercased()) } }
    }
}

/// Whether a key chord ends on the key that fires a window's default button.
public func firesDefaultButton(_ chord: String) -> Bool {
    ["return", "enter"].contains(lastKey(chord))
}

/// Whether a key chord ends on the key that presses the control the keyboard
/// is on.
public func pressesFocusedControl(_ chord: String) -> Bool {
    lastKey(chord) == "space"
}

/// Whether a key chord is Command with a Delete key: what is chosen goes to
/// the Trash, or for good.
public func throwsAway(_ chord: String) -> Bool {
    ["delete", "backspace", "forwarddelete"].contains(lastKey(chord))
        && parts(chord).contains { KeyboardInputSafety.modifierKind($0) == .command }
}

/// The key a chord presses, as the helper posts it: its last part that names
/// no modifier.
private func lastKey(_ chord: String) -> String {
    parts(chord).last { KeyboardInputSafety.modifierKind($0) == nil } ?? ""
}

private func parts(_ chord: String) -> [String] {
    chord.split(separator: "+").map { $0.trimmingCharacters(in: .whitespaces).lowercased() }
}
