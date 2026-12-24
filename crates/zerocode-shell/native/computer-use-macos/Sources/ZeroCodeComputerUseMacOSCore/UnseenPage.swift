import CoreGraphics

/// Chromium tells the accessibility side what a page says with the frame it
/// draws it in, and a page nobody sees draws no frame: what a press in a window
/// wholly behind others changed was told only with the press after it, however
/// long one waited (ten of ten, Chrome for Testing). A page that is asked for any
/// action tells what stands in it first, so a look at such a window asks before
/// it reads.
public enum UnseenPage {
    /// What every element of a Chromium page offers and no other's does: the page
    /// says itself whose it is, where a list of apps would miss some.
    public static let chromiumMark = "ChromeAXNodeId"
    /// What it is asked for: to be in view, which the page of a window is
    /// already, so nothing moves. One that stands in another page is not asked:
    /// the page around it would scroll to it. `AXIncrement` brings the words as well, but
    /// Chromium takes it for the person's own touch
    /// (`AXNodeObject::OnNativeIncrementAction` notifies a user activation).
    public static let ask = "AXScrollToVisible"
    /// How long the words are on their way: 6 to 8 ms measured. The look after
    /// an act that sees no change asks and reads once more.
    public static let onTheirWayMicros: UInt32 = 30_000

    /// Whether the windows above it leave no part of a window to be seen on any
    /// display. A see-through window above counts as covering: a page asked
    /// without need is only asked.
    public static func isUnseen(_ window: CGRect, above: [CGRect], displays: [CGRect]) -> Bool {
        displays.allSatisfy { display in
            let shown = window.intersection(display)
            return shown.isEmpty || shown.remainder(minus: above).isEmpty
        }
    }
}
