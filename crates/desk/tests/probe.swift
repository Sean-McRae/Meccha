// What a window of macOS takes when it is handed to its program alone, while
// another program is in front. Prints a table; run on GitHub's machines.
import AppKit
import ApplicationServices

setvbuf(stdout, nil, _IONBF, 0)
let appPath = CommandLine.arguments[1]
func start(_ args: [String]) -> Process {
    let p = Process()
    p.executableURL = URL(fileURLWithPath: appPath)
    p.arguments = args
    try! p.run()
    return p
}
func sym<T>(_ name: String, _ t: T.Type) -> T? {
    _ = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_LAZY)
    guard let p = dlsym(UnsafeMutableRawPointer(bitPattern: -2), name) else { print("no \(name)"); return nil }
    return unsafeBitCast(p, to: t)
}
typealias SetLoc = @convention(c) (CGEvent, CGPoint) -> Void
typealias PostPid = @convention(c) (pid_t, CGEvent) -> Void
typealias PostRec = @convention(c) (UnsafeMutableRawPointer, UnsafeMutableRawPointer) -> Int32
typealias ForPid = @convention(c) (pid_t, UnsafeMutableRawPointer) -> Int32
let setLoc = sym("CGEventSetWindowLocation", SetLoc.self)
let slPost = sym("SLEventPostToPid", PostPid.self)
let postRec = sym("SLPSPostEventRecordTo", PostRec.self)
let forPid = sym("GetProcessForPID", ForPid.self)

func attr(_ e: AXUIElement, _ n: String) -> CFTypeRef? {
    var v: CFTypeRef?
    return AXUIElementCopyAttributeValue(e, n as CFString, &v) == .success ? v : nil
}
func kids(_ e: AXUIElement) -> [AXUIElement] { (attr(e, "AXChildren") as? [AXUIElement]) ?? [] }
func all(_ e: AXUIElement, _ d: Int = 0) -> [AXUIElement] { d > 6 ? [] : [e] + kids(e).flatMap { all($0, d + 1) } }
func place(_ e: AXUIElement) -> CGRect {
    var p = CGPoint.zero, s = CGSize.zero
    if let v = attr(e, "AXPosition") { AXValueGetValue(v as! AXValue, .cgPoint, &p) }
    if let v = attr(e, "AXSize") { AXValueGetValue(v as! AXValue, .cgSize, &s) }
    return CGRect(origin: p, size: s)
}
struct Win { let pid: pid_t; let id: Int; let frame: CGRect }
func window(_ title: String) -> Win? {
    for d in (CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], 0) as? [[String: Any]]) ?? [] {
        if (d["kCGWindowName"] as? String) == title || title.isEmpty {
            var r = CGRect.zero
            CGRectMakeWithDictionaryRepresentation(d["kCGWindowBounds"] as! CFDictionary, &r)
            return Win(pid: d["kCGWindowOwnerPID"] as! pid_t, id: d["kCGWindowNumber"] as! Int, frame: r)
        }
    }
    return nil
}
func front() -> String { "\(NSWorkspace.shared.frontmostApplication?.processIdentifier ?? 0)" }

let work = start([])
sleep(3)
let person = start(["Person", "420", "260"])
sleep(3)
guard let w = window("Desk test"), let me = window("Person") else { print("no windows"); exit(1) }
print("work \(w) person \(me) front \(front())")
let app = AXUIElementCreateApplication(w.pid)
let tree = all((attr(app, "AXWindows") as! [AXUIElement])[0])
func find(_ role: String, _ title: String) -> AXUIElement? {
    tree.first { (attr($0, "AXRole") as? String) == role && ((attr($0, "AXTitle") as? String) == title || (attr($0, "AXDescription") as? String) == title) }
}
let texts = tree.filter { (attr($0, "AXRole") as? String) == "AXStaticText" }
func says() -> String { texts.compactMap { attr($0, "AXValue") as? String }.first { !["Name:", "Color:", "Password:"].contains($0) && !$0.hasPrefix("Fruit ") && !["Apple", "Banana", "Cherry"].contains($0) } ?? "?" }
let name = find("AXTextField", "Name")!
let greet = find("AXButton", "Greet")!, loud = find("AXCheckBox", "Loud")!

func record(_ kind: UInt8, _ on: UInt8?) {
    guard let postRec, let forPid else { return }
    var psn = [UInt32](repeating: 0, count: 2)
    _ = forPid(w.pid, &psn)
    var b = [UInt8](repeating: 0, count: 0xf8)
    b[4] = 0xf8
    b[8] = kind
    var id = UInt32(w.id)
    withUnsafeBytes(of: &id) { for i in 0..<4 { b[0x3c + i] = $0[i] } }
    if let on { b[0x8a] = on } else { b[0x3a] = 0x10; for i in 0x20..<0x30 { b[i] = 0xff } }
    let r = postRec(&psn, &b)
    if r != 0 { print("record \(r)") }
}

enum How: String, CaseIterable { case plain, ns, nsLoc, sl, active, key, both }
var number = 100
func mouse(_ how: How, _ t: NSEvent.EventType, _ p: CGPoint, _ clicks: Int = 1) {
    let e: CGEvent
    let local = CGPoint(x: p.x - w.frame.minX, y: w.frame.height - (p.y - w.frame.minY))
    if how == .plain {
        e = CGEvent(mouseEventSource: nil, mouseType: CGEventType(rawValue: UInt32(t.rawValue))!, mouseCursorPosition: p, mouseButton: .left)!
        e.setIntegerValueField(.mouseEventClickState, value: Int64(clicks))
    } else {
        number += 1
        e = NSEvent.mouseEvent(with: t, location: local, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: w.id, context: nil, eventNumber: number, clickCount: clicks, pressure: t == .leftMouseUp ? 0 : 1)!.cgEvent!
        e.location = p
    }
    for f: UInt32 in [91, 92] { e.setIntegerValueField(CGEventField(rawValue: f)!, value: Int64(w.id)) }
    if how != .plain && how != .ns { e.setIntegerValueField(CGEventField(rawValue: 51)!, value: Int64(w.id)); setLoc?(e, CGPoint(x: p.x - w.frame.minX, y: p.y - w.frame.minY)) }
    if [.sl, .active, .key, .both].contains(how), let slPost { slPost(w.pid, e) } else { e.postToPid(w.pid) }
    usleep(8000)
}
func click(_ how: How, _ e: AXUIElement) {
    let r = place(e), p = CGPoint(x: r.midX, y: r.midY)
    if how == .active || how == .both { record(0x0d, 1) }
    if how == .key || how == .both { record(1, nil); record(2, nil) }
    usleep(20000)
    mouse(how, .mouseMoved, p)
    mouse(how, .leftMouseDown, p)
    mouse(how, .leftMouseUp, p)
    usleep(250000)
}
func state(_ what: String, _ ok: Bool, _ note: String = "") {
    let f = front()
    print("| \(what.padding(toLength: 34, withPad: " ", startingAt: 0)) | \(ok ? "yes" : "NO ") | front \(f == "\(me.pid)" ? "kept" : "LOST") | \(note)")
}
for how in How.allCases {
    AXUIElementSetAttributeValue(name, "AXValue" as CFString, how.rawValue as CFString)
    click(how, greet)
    state("\(how) button", says() == "Hello " + how.rawValue, says())
    let was = attr(loud, "AXValue") as? Int
    click(how, loud)
    state("\(how) checkbox", (attr(loud, "AXValue") as? Int) != was, says())
    // The board: 240, 420 in the content, under the title bar.
    let p = CGPoint(x: w.frame.minX + 280, y: w.frame.minY + 28 + 460)
    if how == .active || how == .both { record(0x0d, 1) }
    mouse(how, .leftMouseDown, p)
    for i in 1...5 { mouse(how, .leftMouseDragged, CGPoint(x: p.x + CGFloat(i * 20), y: p.y + CGFloat(i * 4))) }
    mouse(how, .leftMouseUp, CGPoint(x: p.x + 100, y: p.y + 20))
    usleep(250000)
    state("\(how) board", says() == "Drew 100 across and 20 down", says())
    // Keys, after a click into the field.
    AXUIElementSetAttributeValue(name, "AXValue" as CFString, "" as CFString)
    click(how, name)
    for c in "ab" {
        for down in [true, false] {
            let e = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: down)!
            var u = Array(String(c).utf16)
            e.keyboardSetUnicodeString(stringLength: 1, unicodeString: &u)
            if how.rawValue == "plain" || how == .ns || how == .nsLoc { e.postToPid(w.pid) } else { slPost?(w.pid, e) }
            usleep(5000)
        }
    }
    usleep(200000)
    state("\(how) letters after a click", (attr(name, "AXValue") as? String) == "ab", (attr(name, "AXValue") as? String) ?? "-")
    let mine = AXUIElementCreateApplication(me.pid)
    let f = attr(mine, "AXFocusedWindow")
    print("  person still has a focused window: \(f != nil), main: \(f.map { attr($0 as! AXUIElement, "AXMain") as? Bool ?? false } ?? false)")
}
// A window of its own on another space or display.
print("displays:", NSScreen.screens.map { $0.frame })
if let c = NSClassFromString("CGVirtualDisplay") { print("virtual display class: \(c)") }
work.terminate()
person.terminate()
