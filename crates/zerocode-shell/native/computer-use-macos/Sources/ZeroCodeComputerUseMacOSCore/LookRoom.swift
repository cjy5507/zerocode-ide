/// Which elements a look reads of a window that holds more than it may: all
/// that the page shows now, and the rest in reading order while there is room.
public struct LookRoom<Element: Hashable> {
    private let most: Int
    /// What the page shows and the walk has not come to.
    private var kept: Set<Element> = []

    public init(most: Int) { self.most = most }

    /// Keep room for `elements`, wherever in the window they stand.
    public mutating func keep(_ elements: Set<Element>) { kept = elements }

    /// Whether `element` is read, `read` others having been.
    public mutating func takes(_ element: Element, after read: Int) -> Bool {
        kept.remove(element) == nil ? read + kept.count < most : read < most
    }
}
