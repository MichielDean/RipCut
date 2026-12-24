// mirror-target.swift — macOS mirror target for the e2e suite: a real,
// focusable AppKit window the app pastes into, instrumented to mirror its
// own text buffer to disk on every keystroke (plus a periodic tick for
// pastes that land without a KeyRelease, mirroring the Tk target's
// contract in mirror-target.py).
//
// Replaces the Tk target on macOS: Tk's cold start on runner images
// blocked inside tk.Tk() for ~4 minutes (the old 240s buffer-wait was the
// mac e2e's whole overhead); AppKit cold-starts in about a second.
//
// The compiled binary is named "mirror-target", so the driver's System
// Events selectors match "irror-t". Buffer path: E2E_TARGET_OUT
// (KeyRelease/event logging via E2E_TARGET_EV is a Tk-only contract and
// stays unused here). E2E_TARGET_FRONTMOST=keep opts into the runner
// frontmost keeper (macOS runners re-activate Terminal every few hundred
// ms and re-route the app's paste-address snapshot).
import AppKit

final class MirrorTarget: NSObject, NSApplicationDelegate, NSTextViewDelegate {
    let env = ProcessInfo.processInfo.environment
    var outPath = ProcessInfo.processInfo.environment["E2E_TARGET_OUT"] ?? ""
    let evPath = ProcessInfo.processInfo.environment["E2E_TARGET_EV"]
    let keepFront = (ProcessInfo.processInfo.environment["E2E_TARGET_FRONTMOST"] ?? "") == "keep"
    var text: NSTextView!
    var window: NSWindow!

    func mirror() {
        let body = (text.string as NSString).substring(to: text.string.count)
        try? body.data(using: .utf8)?.write(to: URL(fileURLWithPath: outPath))
    }

    func textDidChange(_ notification: Notification) { mirror() }

    func applicationDidFinishLaunching(_ note: Notification) {
        let frame = NSRect(x: 100, y: 120, width: 420, height: 220)
        window = NSWindow(
            contentRect: frame,
            styleMask: [.titled, .resizable, .miniaturizable],
            backing: .buffered, defer: false)
        window.title = "RipCutTarget"
        text = NSTextView(frame: NSRect(x: 0, y: 0, width: 420, height: 220))
        text.string = "start"
        text.isRichText = false
        text.autoresizingMask = [.width, .height]
        text.delegate = self
        window.contentView?.addSubview(text)
        window.makeFirstResponder(text)
        window.makeKeyAndOrderFront(nil)
        mirror()

        // a landed paste is always visible in the buffer file even when no
        // text-change notification follows it (same as the Tk periodic tick)
        let tick = Timer.scheduledTimer(withTimeInterval: 0.3, repeats: true) { [weak self] _ in
            self?.mirror()
        }
        _ = tick

        if keepFront {
            // macOS runners re-activate Terminal every few hundred ms;
            // re-assert frontmost whenever neither the target nor RipCut
            // (bezel) holds focus — best-effort, like the Tk keeper.
            let keeper = Timer.scheduledTimer(withTimeInterval: 0.3, repeats: true) { [weak self] _ in
                guard let self, NSApp.isActive == false else { return }
                let front = NSWorkspace.shared.frontmostApplication?.localizedName ?? ""
                if !(front.contains("RipCut") || front.contains("irror")) {
                    NSApp.activate(ignoringOtherApps: true)
                }
            }
            _ = keeper
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
}

let app = NSApplication.shared
let delegate = MirrorTarget()
if delegate.outPath.isEmpty {
    FileHandle.standardError.write("mirror-target: E2E_TARGET_OUT is required\n".data(using: .utf8)!)
    exit(2)
}
// readiness observable: the startup buffer mirrors BEFORE window creation,
// so target readiness is independent of runner WindowServer cold-start time
try? "start".data(using: .utf8)?.write(to: URL(fileURLWithPath: delegate.outPath))
FileHandle.standardError.write("mirror-target: started, startup buffer mirrored\n".data(using: .utf8)!)
app.delegate = delegate
app.setActivationPolicy(.regular)
app.run()
