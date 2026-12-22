/// Which check of a field's window refused a change (`requireValueWindow`):
/// the first word of that `window_stale` refusal, as `secret_field` is of its
/// own. A typed step's line drops the message, which can carry the value, and
/// keeps this word beside the code. The words are the core's
/// (`window_stale_reason`); a source contract holds them alike.
public enum WindowStaleReason: String, CaseIterable, Sendable {
    /// The field sits on a menu or another surface, which names no window.
    case fieldOnSurface = "field_on_surface"
    /// The element is not in the window its look read, or is gone from it.
    /// A press or a look by an element's number is refused by it too.
    case elementNotInWindow = "element_not_in_window"
    /// Nothing tells the window from the app's others, or it is another one.
    case windowUnidentified = "window_unidentified"
    /// The window moved, was resized or is not visible.
    case windowMovedOrHidden = "window_moved_or_hidden"

    /// A refusal's message, this word first.
    public func said(_ sentence: String) -> String { "\(rawValue): \(sentence)" }
}
