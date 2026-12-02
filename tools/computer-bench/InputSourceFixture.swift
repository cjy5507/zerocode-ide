// Two editable receivers. Only the ordinary field accepts AXValue writes.
// The helper lists a field as a plain input only when it reports AXEnabled, which a bare
// NSTextView does not: the ordinary field says so itself, and the Unicode field stays unlisted.
import AppKit
import Carbon

private func inputSourceID() -> String? {
    guard let source = TISCopyCurrentKeyboardInputSource()?.takeRetainedValue(),
          let value = TISGetInputSourceProperty(source, kTISPropertyInputSourceID) else { return nil }
    return Unmanaged<CFString>.fromOpaque(value).takeUnretainedValue() as String
}

@MainActor
private final class WritableField: NSTextView {
    override func isAccessibilityEnabled() -> Bool { true }
}

@MainActor
private final class UnicodeField: NSTextView {
    override func isAccessibilitySelectorAllowed(_ selector: Selector) -> Bool {
        if selector == #selector(setAccessibilityValue(_:)) { return false }
        return super.isAccessibilitySelectorAllowed(selector)
    }
}

@MainActor
private final class SampleWindow: NSWindow {
    var interrupted = false

    override func sendEvent(_ event: NSEvent) {
        switch event.type {
        case .keyDown, .keyUp, .flagsChanged, .leftMouseDown, .rightMouseDown, .otherMouseDown, .scrollWheel:
            // The CU helper tags its key events. Do not record a returning person's input.
            guard let raw = event.cgEvent, raw.getIntegerValueField(.eventSourceUserData) != 0 else {
                interrupted = true
                return
            }
        default: break
        }
        super.sendEvent(event)
    }
}

@MainActor
private final class Sample: NSObject, NSApplicationDelegate {
    let stateFile: URL
    private let initialPointer = NSEvent.mouseLocation
    let writable = WritableField(frame: NSRect(x: 0, y: 60, width: 360, height: 60))
    let unicode = UnicodeField(frame: NSRect(x: 0, y: 0, width: 360, height: 60))
    let window = SampleWindow(contentRect: NSRect(x: 100, y: 100, width: 360, height: 120),
                              styleMask: [.titled], backing: .buffered, defer: false)
    let fieldName: String
    private var field: NSTextView { fieldName == "unicode" ? unicode : writable }

    init(stateFile: URL, fieldName: String) {
        self.stateFile = stateFile
        self.fieldName = fieldName
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        window.title = "Input source fixture"
        writable.setAccessibilityLabel("Input source sample")
        unicode.setAccessibilityLabel("Unicode key sample")
        for view in [writable, unicode] {
            view.isRichText = false
            view.isAutomaticTextReplacementEnabled = false
            view.isAutomaticSpellingCorrectionEnabled = false
            window.contentView?.addSubview(view)
        }
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(field)
        NSApp.activate(ignoringOtherApps: true)
        Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.record() }
        }
        Timer.scheduledTimer(withTimeInterval: 55, repeats: false) { _ in
            MainActor.assumeIsolated { NSApp.terminate(nil) }
        }
    }

    func applicationDidResignActive(_ notification: Notification) { window.interrupted = true }

    private func record() {
        if NSEvent.mouseLocation != initialPointer { window.interrupted = true }
        // Two-set maps the s key to nieun and the Unicode event's key code 0 to mieum.
        // Keep other outcomes distinguishable without saving unrecognised text.
        let value = field.string
        let safeValues = ["", "s", "ㄴ", "ᄂ", "ᆫ", "ㅁ", "ᄆ", "ᆷ"]
        let state: [String: Any] = [
            "pid": ProcessInfo.processInfo.processIdentifier, "bundle": Bundle.main.bundleIdentifier ?? "",
            "window": window.windowNumber, "field": fieldName,
            "focused": NSApp.isActive && window.isKeyWindow && window.firstResponder === field,
            "interrupted": window.interrupted, "source": inputSourceID() ?? "",
            "value": safeValues.contains(value) ? value : "<other>", "marked": field.hasMarkedText(),
            "updated": ProcessInfo.processInfo.systemUptime,
        ]
        if let data = try? JSONSerialization.data(withJSONObject: state) {
            try? data.write(to: stateFile, options: .atomic)
        }
    }
}

@main
private struct InputSourceFixture {
    @MainActor static func main() {
        let args = CommandLine.arguments
        if args.count == 2, args[1] == "--source-id" {
            guard let source = inputSourceID() else { exit(1) }
            print(source)
            return
        }
        guard args.count == 3, ["writable", "unicode"].contains(args[2]) else { exit(64) }
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        let sample = Sample(stateFile: URL(fileURLWithPath: args[1]), fieldName: args[2])
        app.delegate = sample
        withExtendedLifetime(sample) { app.run() }
    }
}
