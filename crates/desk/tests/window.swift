// A small window to try the desktop's hands on, of AppKit's own controls.
import AppKit

final class App: NSObject, NSApplicationDelegate, NSTableViewDataSource, NSTableViewDelegate {
    let win = NSWindow(contentRect: NSRect(x: 200, y: 200, width: 640, height: 480), styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: false)
    let name = NSTextField(), secret = NSSecureTextField(), said = NSTextField(labelWithString: "Nothing yet")
    let color = NSPopUpButton(), notes = NSTextView(), fruits = NSTableView()

    func add(_ v: NSView, _ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat) {
        v.frame = NSRect(x: x, y: 480 - y - h, width: w, height: h)
        win.contentView!.addSubview(v)
    }

    func applicationDidFinishLaunching(_ n: Notification) {
        win.title = "Desk test"
        // Select all, copy and paste come from a Mac program's own menu.
        let menu = NSMenu(), first = NSMenuItem(), edit = NSMenuItem(), items = NSMenu(title: "Edit")
        items.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        items.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        items.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        first.submenu = NSMenu()
        edit.submenu = items
        menu.addItem(first)
        menu.addItem(edit)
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
        win.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    @objc func greet() { said.stringValue = "Hello " + name.stringValue }
    @objc func loud(_ b: NSButton) { said.stringValue = b.state == .on ? "Loud on" : "Loud off" }
    @objc func colored() { said.stringValue = "Color " + (color.titleOfSelectedItem ?? "none") }
    @objc func ask() {
        let a = NSAlert()
        a.messageText = "Go on with it?"
        a.addButton(withTitle: "Yes")
        a.addButton(withTitle: "No")
        said.stringValue = a.runModal() == .alertFirstButtonReturn ? "Said yes" : "Said no"
    }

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
