// A window with very many controls: rows of a text, a field and a button, far
// more than can be seen. many <rows> <beat>: so many milliseconds until one
// more comes in on top, for ever; 0: none comes. The title says which row is on
// top and how many can be seen whole, what the window itself knows of it, or
// which one was accepted.
import AppKit

final class Flipped: NSView {
    override var isFlipped: Bool { true }
}

final class App: NSObject, NSApplicationDelegate {
    let win = NSWindow(contentRect: NSRect(x: 200, y: 200, width: 460, height: 600), styleMask: [.titled, .closable], backing: .buffered, defer: false)
    let all = Flipped()
    var many = Int(CommandLine.arguments[1])!
    let beat = Double(CommandLine.arguments[2])!
    var rows: [NSView] = []

    func row(_ n: Int) -> NSView {
        let pane = NSView(frame: NSRect(x: 0, y: 0, width: 440, height: 28))
        let words = NSTextField(labelWithString: "Request \(n)")
        words.frame = NSRect(x: 16, y: 4, width: 100, height: 20)
        let note = NSTextField(frame: NSRect(x: 130, y: 2, width: 150, height: 24))
        note.setAccessibilityLabel("Note")
        let yes = NSButton(title: "Accept", target: self, action: #selector(accepted))
        yes.tag = n
        yes.frame = NSRect(x: 290, y: 0, width: 90, height: 28)
        [words, note, yes].forEach(pane.addSubview)
        return pane
    }

    let pane = NSScrollView(frame: NSRect(x: 0, y: 0, width: 460, height: 600))

    func truth() {
        let height = Int(pane.contentView.bounds.height)
        win.title = "Desk many \(many) \(rows.indices.prefix { 30 * $0 + 28 <= height }.count)"
    }

    func place() {
        for (i, r) in rows.enumerated() { r.setFrameOrigin(NSPoint(x: 0, y: 30 * i)) }
        all.setFrameSize(NSSize(width: 440, height: 30 * rows.count))
    }

    func applicationDidFinishLaunching(_ n: Notification) {
        win.title = "Desk many"
        pane.hasVerticalScroller = true
        pane.documentView = all
        win.contentView!.addSubview(pane)
        rows = (1...many).reversed().map(row)
        rows.forEach(all.addSubview)
        place()
        truth()
        if beat > 0 {
            Timer.scheduledTimer(withTimeInterval: beat / 1000, repeats: true) { _ in
                self.many += 1
                let r = self.row(self.many)
                self.rows.insert(r, at: 0)
                self.all.addSubview(r, positioned: .below, relativeTo: self.all.subviews.first)
                self.place()
                self.truth()
            }
        }
        win.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    @objc func accepted(_ b: NSButton) { win.title = "Desk many: accepted \(b.tag)" }
}

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let it = App()
app.delegate = it
app.run()
