// A small window to try the desktop's hands on, of AppKit's own controls.
import AppKit

let said = NSTextField(labelWithString: "Nothing yet")

/// A place that draws what the mouse does and is no control to anybody.
final class Board: NSView {
    var line: [NSPoint] = []
    override var isFlipped: Bool { true }
    override func acceptsFirstMouse(for e: NSEvent?) -> Bool { true }
    func at(_ e: NSEvent) -> NSPoint { convert(e.locationInWindow, from: nil) }
    override func mouseDown(with e: NSEvent) { line = [at(e)]; needsDisplay = true }
    override func mouseDragged(with e: NSEvent) { line.append(at(e)); needsDisplay = true }
    override func mouseUp(with e: NSEvent) {
        guard let a = line.first else { return }
        let b = at(e)
        said.stringValue = "Drew \(Int((b.x - a.x).rounded())) across and \(Int((b.y - a.y).rounded())) down"
    }
    override func draw(_ r: NSRect) {
        NSColor.white.setFill()
        bounds.fill()
        let p = NSBezierPath()
        for (i, q) in line.enumerated() { if i == 0 { p.move(to: q) } else { p.line(to: q) } }
        NSColor.black.setStroke()
        p.stroke()
    }
}

final class App: NSObject, NSApplicationDelegate, NSTableViewDataSource, NSTableViewDelegate {
    let win = NSWindow(contentRect: NSRect(x: 200, y: 200, width: 640, height: 560), styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: false)
    let name = NSTextField(), secret = NSSecureTextField()
    let color = NSPopUpButton(), notes = NSTextView(), fruits = NSTableView()

    func add(_ v: NSView, _ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat) {
        v.frame = NSRect(x: x, y: 560 - y - h, width: w, height: h)
        win.contentView!.addSubview(v)
    }

    func applicationDidFinishLaunching(_ n: Notification) {
        // The person's twin has a name and a place of its own.
        let args = CommandLine.arguments
        win.title = args.count > 1 ? args[1] : "Desk test"
        if args.count > 3, let x = Double(args[2]), let y = Double(args[3]) { win.setFrameTopLeftPoint(NSPoint(x: x, y: NSScreen.screens[0].frame.height - y)) }
        // Select all, copy and paste come from a Mac program's own menu.
        let menu = NSMenu(), first = NSMenuItem(), edit = NSMenuItem(), items = NSMenu(title: "Edit")
        items.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        items.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        items.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        first.submenu = NSMenu()
        edit.submenu = items
        let tools = NSMenuItem(), one = NSMenu(title: "Tools")
        let wipe = one.addItem(withTitle: "Wipe board", action: #selector(wiped), keyEquivalent: "")
        wipe.target = self
        tools.submenu = one
        menu.addItem(first)
        menu.addItem(edit)
        menu.addItem(tools)
        NSApp.mainMenu = menu
        add(NSTextField(labelWithString: "Name:"), 20, 22, 80, 20)
        name.setAccessibilityLabel("Name")
        add(name, 110, 20, 240, 24)
        add(NSButton(title: "Greet", target: self, action: #selector(greet)), 370, 16, 100, 32)
        add(NSButton(checkboxWithTitle: "Loud", target: self, action: #selector(loud)), 20, 60, 120, 24)
        add(NSButton(title: "Ask me", target: self, action: #selector(ask)), 370, 56, 100, 32)
        add(NSTextField(labelWithString: "Color:"), 20, 102, 80, 20)
        color.addItems(withTitles: ["Red", "Green", "Blue"])
        color.target = self
        color.action = #selector(colored)
        color.setAccessibilityLabel("Color")
        add(color, 110, 98, 160, 26)
        add(NSTextField(labelWithString: "Password:"), 20, 142, 80, 20)
        secret.setAccessibilityLabel("Password")
        add(secret, 110, 140, 160, 24)
        let column = NSTableColumn(identifier: .init("fruit"))
        column.title = "Fruits"
        column.width = 170
        fruits.addTableColumn(column)
        fruits.dataSource = self
        fruits.delegate = self
        let list = NSScrollView()
        list.documentView = fruits
        list.hasVerticalScroller = true
        add(list, 20, 190, 200, 160)
        let text = NSScrollView()
        notes.frame = NSRect(x: 0, y: 0, width: 330, height: 160)
        notes.autoresizingMask = [.width]
        notes.setAccessibilityLabel("Notes")
        text.documentView = notes
        add(text, 240, 190, 340, 160)
        add(said, 20, 380, 560, 24)
        add(Board(), 240, 420, 340, 100)
        win.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    @objc func wiped() { said.stringValue = "Wiped" }
    @objc func greet() { said.stringValue = "Hello " + name.stringValue }
    @objc func loud(_ b: NSButton) { said.stringValue = b.state == .on ? "Loud on" : "Loud off" }
    @objc func colored() { said.stringValue = "Color " + (color.titleOfSelectedItem ?? "none") }
    @objc func ask() {
        // Not NSAlert: it looks for the program's icon first, and this one
        // is no more than a file.
        let p = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 280, height: 110), styleMask: [.titled], backing: .buffered, defer: false)
        p.title = "Question"
        let text = NSTextField(labelWithString: "Go on with it?")
        text.frame = NSRect(x: 20, y: 70, width: 240, height: 20)
        let yes = NSButton(title: "Yes", target: self, action: #selector(answered)), no = NSButton(title: "No", target: self, action: #selector(answered))
        yes.tag = 1
        yes.frame = NSRect(x: 150, y: 15, width: 100, height: 32)
        no.frame = NSRect(x: 40, y: 15, width: 100, height: 32)
        for v in [text, yes, no] { p.contentView!.addSubview(v) }
        p.center()
        let answer = NSApp.runModal(for: p)
        p.orderOut(nil)
        said.stringValue = answer.rawValue == 1 ? "Said yes" : "Said no"
    }
    @objc func answered(_ b: NSButton) { NSApp.stopModal(withCode: NSApplication.ModalResponse(rawValue: b.tag)) }

    func fruit(_ i: Int) -> String { i < 3 ? ["Apple", "Banana", "Cherry"][i] : "Fruit \(i + 1)" }
    func numberOfRows(in t: NSTableView) -> Int { 40 }
    func tableView(_ t: NSTableView, viewFor c: NSTableColumn?, row: Int) -> NSView? { NSTextField(labelWithString: fruit(row)) }
    func tableViewSelectionDidChange(_ n: Notification) { if fruits.selectedRow >= 0 { said.stringValue = "Took " + fruit(fruits.selectedRow) } }
    func applicationShouldTerminateAfterLastWindowClosed(_ a: NSApplication) -> Bool { true }
}

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let me = App()
app.delegate = me
app.run()
