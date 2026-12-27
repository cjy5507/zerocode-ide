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

    /// What stands between the words of two controls, an empty line: a word that
    /// counts only as all a label says is looked for in each (`confirmKind`).
    public static let apart = "\n\n"

    public static func labels(focused: String?, defaultButton: String?) -> String? {
        let labels = [focused, defaultButton].compactMap { $0 }.filter { !$0.isEmpty }
        return labels.isEmpty ? nil : labels.joined(separator: apart)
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
        return labels.isEmpty ? nil : labels.joined(separator: apart)
    }

    /// The name an app gave its own action: macOS spells one as
    /// `Name:<name>` then its target and selector, a line each.
    public static func customActionName(_ raw: String) -> String {
        let first = raw.split(separator: "\n", maxSplits: 1).first.map(String.init) ?? raw
        return first.hasPrefix("Name:") ? String(first.dropFirst("Name:".count)) : first
    }

    /// What a Return or an Enter would press (§1.5): the focused control and
    /// its window's default button, each apart — the default button found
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

    /// The most elements a form's box holds; one that holds more is the page.
    static let mostInAForm = 200

    /// What a Return sends a page's form from, as Chrome and Safari name it on a
    /// Mac: a field of one line, and what is ticked, chosen or stepped.
    private static let sendsItsForm: Set<String> = [
        "AXTextField", "AXComboBox", "AXCheckBox", "AXRadioButton", "AXPopUpButton", "AXSlider", "AXIncrementor", "AXDateTimeArea",
    ]

    /// The buttons a Return on a page's `field` may press beside what
    /// `keyLabels` reads: a page sends a form by the form's own button, which no
    /// window names as its default. Nothing here tells a form from the boxes
    /// around it, so these are the buttons of the nearest box that has any. On
    /// 100 public pages that named all 19 the person is asked about, and one of
    /// the other 98 (2026-12-24); from what is ticked, chosen or stepped there, 36
    /// of 38 and one of 273 (2026-12-27). None for a field of several lines, or one
    /// that no page is around.
    public static func formButtons<Element>(
        around field: Element, role: (Element) -> String?, parent: (Element) -> Element?, children: (Element) -> [Element],
        same: (Element, Element) -> Bool, label: (Element) -> String?
    ) -> [String] {
        guard sendsItsForm.contains(role(field) ?? "") else { return [] }
        var boxes: [(element: Element, isPage: Bool)] = [], up = parent(field)
        while let box = up, boxes.count < MarkPin.regionDepth, let kind = role(box), kind != "AXWindow" {
            boxes.append((box, kind == "AXWebArea"))
            up = parent(box)
        }
        // A shop's card fields stand in frames of their own: up to the outermost page.
        guard let page = boxes.lastIndex(where: \.isPage) else { return [] }
        var from = field
        for (box, _) in boxes[...page] {
            var inside = children(box).filter { !same($0, from) }, at = 0, said: [String] = []
            while at < inside.count {
                if at == mostInAForm { return [] }
                let one = inside[at]
                at += 1
                if role(one) == "AXButton" { said += [label(one)].compactMap { $0 } } else { inside += children(one) }
            }
            if !said.isEmpty { return said }
            from = box
        }
        return []
    }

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
    /// its title and what it says for itself, else by the texts in it, and a
    /// button by both: its name may leave out the "Pay" written on it. What a
    /// control inside it is called is that one's own, and is left out. A page,
    /// a window and a larger area are no control. `named`: the press names `hit`
    /// itself, by its number or its words, rather than a point in it: a row's
    /// title may hold an inner control's words, and is then read without them. A
    /// link and a button are pressed whole, and keep theirs.
    public static func pressLabels<Element>(
        hit: Element, shown: String?, named: Bool = false,
        read: (Element) -> Face, parent: (Element) -> Element?, children: (Element) -> [Element]
    ) -> String? {
        let words = controlWords(from: hit, named: named, read, parent, children)
        func isRow(_ face: Face) -> Bool { face.presses && !BackgroundInput.pressableRoles.contains(face.role) }
        var lines = named && !words.isEmpty && isRow(read(hit)) ? [] : [shown].compactMap { $0 }
        for word in words where !lines.contains(word) { lines.append(word) }
        return lines.isEmpty ? nil : lines.joined(separator: "\n")
    }

    /// Whether a press at `hit` goes to a word, to a button or a link, named or
    /// not, or to another control that says something: any may be another thing
    /// after the press before it. A page may press by a word that nobody told
    /// is a control. A picture in none is a game's, whatever it is called, and
    /// takes presses anywhere on it.
    public static func speaks<Element>(
        hit: Element, read: (Element) -> Face, parent: (Element) -> Element?, children: (Element) -> [Element]
    ) -> Bool {
        let role = read(hit).role
        if role == "AXStaticText" { return true }
        var next: Element? = hit
        for _ in 0..<5 {
            guard let element = next else { break }
            let role = read(element).role
            if areas.contains(role) { break }
            if BackgroundInput.pressableRoles.contains(role) { return true }
            next = parent(element)
        }
        return role != "AXImage" && !controlWords(from: hit, named: false, read, parent, children).isEmpty
    }

    /// Whether a plain click on `hit` only puts the cursor there: it is a text
    /// field, or a word in one - never a button that an editor holds.
    public static func takesCursor<Element>(hit: Element, read: (Element) -> Face, parent: (Element) -> Element?) -> Bool {
        let face = read(hit)
        if MarkPin.textEntryRoles.contains(face.role) { return true }
        return !face.presses && parent(hit).map { MarkPin.textEntryRoles.contains(read($0).role) } == true
    }

    /// What holds controls and is none, whatever it offers.
    private static let areas: Set<String> = ["AXWebArea", "AXScrollArea", "AXWindow", "AXApplication"]

    private static func controlWords<Element>(
        from hit: Element, named: Bool, _ read: (Element) -> Face, _ parent: (Element) -> Element?, _ children: (Element) -> [Element]
    ) -> [String] {
        var next: Element? = hit
        for step in 0..<5 {
            guard let element = next else { return [] }
            let face = read(element)
            if areas.contains(face.role) { return [] }
            if face.presses {
                let isButton = face.role == "AXButton"
                if !isButton, face.title == nil, let says = face.says { return [says] }
                let itself = (named && step == 0) || BackgroundInput.pressableRoles.contains(face.role)
                var title = face.title, texts: [String] = [], left = children(element), seen = 0
                while let inside = left.popLast() {
                    seen += 1
                    if seen > mostInAControl {
                        guard itself else { return [face.says].compactMap { $0 } }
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
                let own = [title?.trimmingCharacters(in: .whitespacesAndNewlines), face.says].compactMap { $0 }.filter { !$0.isEmpty }
                if !isButton, !own.isEmpty { return own }
                return own + texts.reversed().filter { text in !own.contains { $0.contains(text) } }
            }
            next = parent(element)
        }
        return []
    }
}
