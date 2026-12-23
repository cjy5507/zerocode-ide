import Foundation

public enum ConfirmationTarget {
    /// What a background press reads before it goes: a field's or a control's
    /// own label, or a row's that a click chooses (`selectable`) — never the
    /// label of a window or a page around what was hit.
    public static func backgroundLabel(role: String, actions: [String], label: String?, selectable: @autoclosure () -> Bool = false) -> String? {
        guard MarkPin.textEntryRoles.contains(role)
                || BackgroundInput.clickAction(actions: actions, textEntry: false, plainLeftClick: true) != nil
                || selectable(),
              let label, !label.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        return label
    }

    public static func labels(focused: String?, defaultButton: String?) -> String? {
        let labels = [focused, defaultButton].compactMap { $0 }.filter { !$0.isEmpty }
        return labels.isEmpty ? nil : labels.joined(separator: "\n")
    }

    /// What an app's own action on a control lands on, for the person's last
    /// step: the control's label, the name of an action the app named itself
    /// (a row's "Delete"), and — for a confirm, which fires what a Return
    /// fires — the default button of the dialog around it.
    public static func secondaryActionLabels(action: String, label: String?, defaultButton: String?) -> String? {
        let named = action.hasPrefix("AX") ? nil : customActionName(action)
        let fired = action == "AXConfirm" ? defaultButton : nil
        let labels = [label, named, fired].compactMap { $0 }
            .filter { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        return labels.isEmpty ? nil : labels.joined(separator: "\n")
    }

    /// The name an app gave its own action: macOS spells one as
    /// `Name:<name>` then its target and selector, a line each.
    public static func customActionName(_ raw: String) -> String {
        let first = raw.split(separator: "\n", maxSplits: 1).first.map(String.init) ?? raw
        return first.hasPrefix("Name:") ? String(first.dropFirst("Name:".count)) : first
    }

    /// What a Return or an Enter would press (§1.5): the focused control and
    /// its window's default button, a line each — the default button found
    /// through `button` first, then the focused control's label and the
    /// button's through `label`, in that order. A verb's key and a reflex
    /// run's key are read alike (t-120197).
    public static func defaultButtonLabels<Element>(
        focused: Element?, window: Element?, button: (Element) -> Element?, label: (Element) -> String?
    ) -> String? {
        let found = window.flatMap(button)
        return labels(focused: focused.flatMap(label), defaultButton: found.flatMap(label))
    }

    /// What `chord` would press: for a Return or an Enter, `defaultButtonLabels`;
    /// for a Space, the control the keyboard is on, where it is one a Space
    /// presses; for any other key, nothing.
    public static func keyLabels<Element>(
        _ chord: String, focused: Element?, window: Element?,
        role: (Element) -> String?, button: (Element) -> Element?, label: (Element) -> String?
    ) -> String? {
        if firesDefaultButton(chord) { return defaultButtonLabels(focused: focused, window: window, button: button, label: label) }
        guard pressesFocusedControl(chord), let focused, spaceRoles.contains(role(focused) ?? "") else { return nil }
        return label(focused)
    }

    private static let spaceRoles: Set<String> = [
        "AXButton", "AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXMenuButton", "AXMenuItem", "AXDisclosureTriangle",
    ]

    /// One element on the way up from a press: its role, its title - which a
    /// web page makes of all that is in it - what it says for itself (its
    /// description, or a text's words), and whether it takes a press.
    public struct Face {
        let role: String, title: String?, says: String?
        public let presses: Bool

        public init(role: String, title: String?, says: String?, presses: Bool) {
            (self.role, self.title, self.says, self.presses) = (role, title, says, presses)
        }
    }

    /// The most elements a control holds; one that holds more is an area
    /// things are pressed in - unless it is a button, a link, or what the press
    /// itself names, which is read from its end up to here.
    static let mostInAControl = 24

    /// What a press at a point is read as, a line each: what was hit says for
    /// itself (`shown`), and the words of the control the press goes to - the
    /// nearest element from the hit up that takes one. A price beside "Pay" in
    /// one link says nothing of the paying (2026-12-23). A control is read by
    /// what it says for itself, else by its title, else by the texts in it; what
    /// a control inside it is called is that one's own, and is left out. A page,
    /// a window and a larger area are no control. `named`: the press names `hit`
    /// itself, by its number or its words, rather than a point in it.
    public static func pressLabels<Element>(
        hit: Element, shown: String?, named: Bool = false,
        read: (Element) -> Face, parent: (Element) -> Element?, children: (Element) -> [Element]
    ) -> String? {
        var lines = [shown].compactMap { $0 }
        for word in controlWords(from: hit, named: named, read, parent, children) where !word.isEmpty && !lines.contains(word) { lines.append(word) }
        return lines.isEmpty ? nil : lines.joined(separator: "\n")
    }

    private static func controlWords<Element>(
        from hit: Element, named: Bool, _ read: (Element) -> Face, _ parent: (Element) -> Element?, _ children: (Element) -> [Element]
    ) -> [String] {
        var next: Element? = hit
        for step in 0..<5 {
            guard let element = next else { return [] }
            let face = read(element)
            if ["AXWebArea", "AXScrollArea", "AXWindow", "AXApplication"].contains(face.role) { return [] }
            if face.presses {
                if let says = face.says { return [says] }
                let itself = (named && step == 0) || BackgroundInput.pressableRoles.contains(face.role)
                var title = face.title, texts: [String] = [], left = children(element), seen = 0
                while let inside = left.popLast() {
                    seen += 1
                    if seen > mostInAControl {
                        guard itself else { return [] }
                        break
                    }
                    let face = read(inside), word = face.says ?? face.title
                    if face.presses {
                        if let word { title = title?.replacingOccurrences(of: word, with: "") }
                    } else {
                        if let word { texts.append(word) }
                        left += children(inside)
                    }
                }
                return title.map { [$0.trimmingCharacters(in: .whitespacesAndNewlines)] } ?? texts.reversed()
            }
            next = parent(element)
        }
        return []
    }
}
