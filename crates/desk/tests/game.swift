// Two small games for the desktop's hands: see game.py, its twin.
import AppKit

let kind = CommandLine.arguments[1], out = CommandLine.arguments[2]
let W = 480.0, H = 360.0, targets = 30, things = 12
var seed = 7

func some(_ n: Double) -> Double {
    seed = (seed * 1103515245 + 12345) & 0x7FFFFFFF
    return Double((seed >> 8) % Int(n))
}

func now() -> Double { ProcessInfo.processInfo.systemUptime }

final class Game: NSView {
    var target = NSPoint(x: 100, y: 100), since = now(), took: [Double] = [], misses = 0
    var thing = NSPoint(x: 200, y: 0), paddle = 200.0, held = Set<UInt16>(), caught = 0, fell = 0
    var over = false, last = now()
    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for e: NSEvent?) -> Bool { true }

    // "still": the target stays, and every event is written down.
    var events: [String] = [], lit = false

    func note(_ line: String) {
        if kind != "still" { return }
        events.append(line)
        try? (events.joined(separator: "\n") + "\n").write(toFile: out, atomically: true, encoding: .utf8)
        needsDisplay = true
    }

    func place(_ e: NSEvent) -> String {
        let p = convert(e.locationInWindow, from: nil)
        return String(format: "%.0f %.0f count=%d key=%d active=%d", p.x, p.y, e.clickCount, win.isKeyWindow ? 1 : 0, app.isActive ? 1 : 0)
    }

    override func mouseUp(with e: NSEvent) { note("up " + place(e)) }
    override func flagsChanged(with e: NSEvent) { note("flags \(e.keyCode) \(e.modifierFlags.contains(.shift) ? "shift" : "none")") }

    func end(_ line: String) {
        over = true
        try? line.write(toFile: out, atomically: true, encoding: .utf8)
        needsDisplay = true
    }

    override func mouseDown(with e: NSEvent) {
        if kind == "still" {
            lit.toggle()
            return note("down " + place(e))
        }
        if kind != "aim" || over { return }
        let p = convert(e.locationInWindow, from: nil)
        if abs(p.x - target.x) <= 12 && abs(p.y - target.y) <= 12 {
            let t = now()
            took.append((t - since) * 1000)
            since = t
            let x = 20 + some(W - 40)
            target = NSPoint(x: x, y: 20 + some(H - 40))
            if took.count == targets {
                let all = took.sorted()
                end(String(format: "%d %d %.1f %.1f", took.count, misses, all[all.count / 2], all.last!))
            }
        } else {
            misses += 1
        }
        needsDisplay = true
    }

    override func keyDown(with e: NSEvent) {
        held.insert(e.keyCode)
        if !e.isARepeat { note("keydown \(e.keyCode)") }
    }
    override func keyUp(with e: NSEvent) {
        held.remove(e.keyCode)
        note("keyup \(e.keyCode)")
    }

    func tick() {
        let t = now(), dt = t - last
        last = t
        if kind != "fall" || over { return }
        paddle = min(W - 40, max(40, paddle + 420 * dt * ((held.contains(124) ? 1 : 0) - (held.contains(123) ? 1 : 0))))
        thing.y += 230 * dt
        if thing.y > H - 24 {
            caught += abs(thing.x - paddle) < 50 ? 1 : 0
            fell += 1
            thing = NSPoint(x: 20 + some(W - 40), y: 0)
            if fell == things { end("\(caught) \(fell - caught) 0 0") }
        }
        needsDisplay = true
    }

    override func draw(_ r: NSRect) {
        func box(_ x: Double, _ y: Double, _ w: Double, _ h: Double, _ c: [Double]) {
            NSColor(deviceRed: c[0] / 255, green: c[1] / 255, blue: c[2] / 255, alpha: 1).setFill()
            NSRect(x: (x - w / 2).rounded(), y: (y - h / 2).rounded(), width: w, height: h).fill()
        }
        if over { return box(W / 2, H / 2, W, H, [32, 64, 192]) }
        box(W / 2, H / 2, W, H, [32, 40, 48])
        if kind == "still" {
            // What a click does is seen at the spot.
            box(W / 2, H / 2, 24, 24, lit ? [255, 200, 48] : [255, 48, 48])
        } else if kind == "aim" {
            box(target.x, target.y, 24, 24, [255, 48, 48])
        } else {
            box(thing.x, thing.y, 20, 20, [255, 48, 48])
            box(paddle, H - 12, 80, 12, [48, 200, 80])
        }
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let win = NSWindow(contentRect: NSRect(x: 140, y: 300, width: W, height: H), styleMask: [.titled, .closable], backing: .buffered, defer: false)
win.title = "Desk game"
let game = Game(frame: NSRect(x: 0, y: 0, width: W, height: H))
win.contentView = game
win.makeKeyAndOrderFront(nil)
win.makeFirstResponder(game)
app.activate(ignoringOtherApps: true)
Timer.scheduledTimer(withTimeInterval: 1.0 / 60, repeats: true) { _ in game.tick() }
app.run()
