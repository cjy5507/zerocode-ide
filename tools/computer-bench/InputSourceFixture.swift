// One editable receiver. Read its marked text as well as committed text,
// without sending a key to commit a Korean syllable.
import AppKit
import Carbon

private func inputSourceID() -> String? {
    guard let source = TISCopyCurrentKeyboardInputSource()?.takeRetainedValue(),
          let value = TISGetInputSourceProperty(source, kTISPropertyInputSourceID) else { return nil }
    return Unmanaged<CFString>.fromOpaque(value).takeUnretainedValue() as String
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
    let field = NSTextView(frame: NSRect(x: 0, y: 0, width: 360, height: 80))
    let window = SampleWindow(contentRect: NSRect(x: 100, y: 100, width: 360, height: 80),
                              styleMask: [.titled], backing: .buffered, defer: false)

    init(stateFile: URL) { self.stateFile = stateFile }

    func applicationDidFinishLaunching(_ notification: Notification) {
        window.title = "Input source fixture"
        field.setAccessibilityLabel("Input source sample")
        field.isRichText = false
        field.isAutomaticTextReplacementEnabled = false
        field.isAutomaticSpellingCorrectionEnabled = false
        window.contentView = field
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
        // The only sample is the Latin s, whose two-set key is nieun. Preserve
        // unexpected outcomes as a mismatch without saving unrecognised text.
        let value = field.string
        let safeValues = ["", "s", "ㄴ", "ᄂ", "ᆫ"]
        let state: [String: Any] = [
            "pid": ProcessInfo.processInfo.processIdentifier, "bundle": Bundle.main.bundleIdentifier ?? "",
            "window": window.windowNumber, "focused": NSApp.isActive && window.isKeyWindow && window.firstResponder === field,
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
        guard args.count == 2 else { exit(64) }
        if args[1] == "--source-id" {
            guard let source = inputSourceID() else { exit(1) }
            print(source)
            return
        }
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        let sample = Sample(stateFile: URL(fileURLWithPath: args[1]))
        app.delegate = sample
        withExtendedLifetime(sample) { app.run() }
    }
}
