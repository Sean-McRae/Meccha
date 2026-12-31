"""The person's window: it holds the focus, covers the screen's middle and is
typed into with real keys the whole time. Whatever takes the focus, covers it
or moves the pointer is written down. Commands by line on stdin:
`NAME` answers with one JSON line of what happened since the last one, after
which they are in their window again; `visit` is a click into whatever is on
top; `end` stops. Linux (X11) and Windows, with what the system has."""
import ctypes, faulthandler, json, sys, threading, time

# Where it hangs, should it hang.
faulthandler.dump_traceback_later(30)

W, H = 1200, 820
wrong, typed, got = [], 0, ""


def note(what):
    if not wrong or wrong[-1] != what:
        wrong.append(what)


class Attributes(ctypes.Structure):
    """XWindowAttributes of Xlib.h; `map_state` 2: on screen."""
    _fields_ = [(n, ctypes.c_int) for n in ("x", "y", "width", "height", "border_width", "depth")] + [
        ("visual", ctypes.c_void_p), ("root", ctypes.c_ulong)] + [
        (n, ctypes.c_int) for n in ("kind", "bit_gravity", "win_gravity", "backing_store")] + [
        ("backing_planes", ctypes.c_ulong), ("backing_pixel", ctypes.c_ulong), ("save_under", ctypes.c_int),
        ("colormap", ctypes.c_ulong), ("map_installed", ctypes.c_int), ("map_state", ctypes.c_int),
        ("all_event_masks", ctypes.c_long), ("your_event_mask", ctypes.c_long), ("do_not_propagate_mask", ctypes.c_long),
        ("override_redirect", ctypes.c_int), ("screen", ctypes.c_void_p)]


class X11:
    def __init__(self):
        from ctypes import byref, c_char, c_int, c_long, c_ulong, c_uint, c_void_p
        x = self.x = ctypes.CDLL("libX11.so.6")
        t = self.t = ctypes.CDLL("libXtst.so.6")
        x.XOpenDisplay.restype = c_void_p
        for f in ("XDefaultRootWindow", "XCreateSimpleWindow", "XStringToKeysym", "XInternAtom", "XGetSelectionOwner"):
            getattr(x, f).restype = c_ulong
        x.XDefaultRootWindow.argtypes = [c_void_p]
        x.XCreateSimpleWindow.argtypes = [c_void_p, c_ulong, c_int, c_int, c_uint, c_uint, c_uint, c_ulong, c_ulong]
        x.XSelectInput.argtypes = [c_void_p, c_ulong, c_long]
        x.XMapRaised.argtypes = x.XRaiseWindow.argtypes = [c_void_p, c_ulong]
        x.XStoreName.argtypes = [c_void_p, c_ulong, ctypes.c_char_p]
        x.XSetInputFocus.argtypes = [c_void_p, c_ulong, c_int, c_ulong]
        x.XGetInputFocus.argtypes = [c_void_p, c_void_p, c_void_p]
        x.XSync.argtypes = [c_void_p, c_int]
        x.XPending.argtypes = [c_void_p]
        x.XNextEvent.argtypes = [c_void_p, c_void_p]
        x.XKeysymToKeycode.argtypes = [c_void_p, c_ulong]
        x.XQueryPointer.argtypes = [c_void_p, c_ulong] + [c_void_p] * 7
        x.XLookupString.argtypes = [c_void_p, c_void_p, c_int, c_void_p, c_void_p]
        t.XTestFakeKeyEvent.argtypes = [c_void_p, c_uint, c_int, c_ulong]
        t.XTestFakeButtonEvent.argtypes = [c_void_p, c_uint, c_int, c_ulong]
        t.XTestFakeMotionEvent.argtypes = [c_void_p, c_int, c_int, c_int, c_ulong]
        self.d = x.XOpenDisplay(None)
        assert self.d, "no X display"
        self.root = x.XDefaultRootWindow(self.d)
        self.w = x.XCreateSimpleWindow(self.d, self.root, 0, 0, W, H, 0, 0, 0xFFFFFF)
        x.XStoreName(self.d, self.w, b"the person's window")
        # Keys, visibility, structure, focus.
        # Something of theirs is in the clipboard.
        x.XInternAtom.argtypes = [c_void_p, ctypes.c_char_p, c_int]
        x.XGetSelectionOwner.argtypes = [c_void_p, c_ulong]
        x.XSetSelectionOwner.argtypes = [c_void_p, c_ulong, c_ulong, c_ulong]
        self.clip = x.XInternAtom(self.d, b"CLIPBOARD", 0)
        # When they last did something, as every toolkit tells the window
        # manager, which keeps others from coming in between by it.
        self.did = x.XInternAtom(self.d, b"_NET_WM_USER_TIME", 0)
        x.XChangeProperty.argtypes = [c_void_p, c_ulong, c_ulong, c_ulong, c_int, c_int, c_void_p, c_int]
        x.XSelectInput(self.d, self.w, 1 | 1 << 16 | 1 << 17 | 1 << 21)
        x.XMapRaised(self.d, self.w)
        x.XSync(self.d, 0)
        # A window that is not on screen yet cannot take the keys: asking for
        # them ends the program. A window manager takes its time over it.
        x.XGetWindowAttributes.argtypes = [c_void_p, c_ulong, c_void_p]
        a, end = Attributes(), time.time() + 20
        while not (x.XGetWindowAttributes(self.d, self.w, byref(a)) and a.map_state == 2):
            assert time.time() < end, "the person's window never came on screen"
            time.sleep(0.02)
        time.sleep(0.5)
        self.front()

    def front(self):
        self.x.XRaiseWindow(self.d, self.w)
        self.x.XSetSelectionOwner(self.d, self.clip, self.w, 0)
        self.x.XSetInputFocus(self.d, self.w, 1, 0)
        self.t.XTestFakeMotionEvent(self.d, -1, 600, 400, 0)
        self.x.XSync(self.d, 0)
        time.sleep(0.3)
        self.events(False)

    def click(self):
        self.t.XTestFakeButtonEvent(self.d, 1, 1, 0)
        self.t.XTestFakeButtonEvent(self.d, 1, 0, 0)
        self.x.XSync(self.d, 0)

    def key(self, c):
        code = self.x.XKeysymToKeycode(self.d, ord(c))
        self.t.XTestFakeKeyEvent(self.d, code, 1, 0)
        self.t.XTestFakeKeyEvent(self.d, code, 0, 0)
        self.x.XSync(self.d, 0)

    def events(self, count=True):
        global got
        ev = (ctypes.c_char * 192)()
        while self.x.XPending(self.d):
            self.x.XNextEvent(self.d, ev)
            kind = ctypes.cast(ev, ctypes.POINTER(ctypes.c_int))[0]
            if kind == 2:
                self.x.XChangeProperty(self.d, self.w, self.did, 6, 32, 0, ctypes.byref(ev, 56), 1)
            if not count:
                continue
            if kind == 2:
                s = (ctypes.c_char * 8)()
                n = self.x.XLookupString(ev, s, 8, None, None)
                got += s.raw[:n].decode()
            elif kind == 10:
                note("it lost the focus")
            elif kind == 15 and ctypes.cast(ctypes.byref(ev, 40), ctypes.POINTER(ctypes.c_int))[0] != 0:
                note("something came over it")

    def look(self):
        self.events()
        f, r = ctypes.c_ulong(), ctypes.c_int()
        self.x.XGetInputFocus(self.d, ctypes.byref(f), ctypes.byref(r))
        if f.value != self.w:
            note("the focus is elsewhere")
        if self.x.XGetSelectionOwner(self.d, self.clip) != self.w:
            note("the clipboard changed")
        a = [ctypes.c_ulong(), ctypes.c_ulong()] + [ctypes.c_int() for _ in range(4)] + [ctypes.c_uint()]
        self.x.XQueryPointer(self.d, self.root, *[ctypes.byref(v) for v in a])
        if (a[2].value, a[3].value) != (600, 400):
            note("the pointer moved")


class Windows:
    def __init__(self):
        import tkinter
        self.u = ctypes.windll.user32
        self.u.SetProcessDPIAware()
        self.u.GetForegroundWindow.restype = self.u.GetAncestor.restype = self.u.WindowFromPoint.restype = ctypes.c_void_p
        self.u.GetAncestor.argtypes = [ctypes.c_void_p, ctypes.c_uint]
        self.tk = tkinter.Tk()
        self.tk.title("the person's window")
        self.tk.geometry(f"{W}x{H}+0+0")
        self.text = tkinter.Text(self.tk)
        self.text.pack(fill="both", expand=True)
        self.front()

    def front(self):
        self.tk.update()
        self.top = self.u.GetAncestor(ctypes.c_void_p(self.tk.winfo_id()), 2)
        # As a person does: a click into the window, which is on top for it.
        # (A program may not come to the front by itself, and Alt alone, which
        # would let it, opens the window's menu and waits there.)
        self.u.SetWindowPos.argtypes = [ctypes.c_void_p, ctypes.c_void_p] + [ctypes.c_int] * 4 + [ctypes.c_uint]
        self.u.SetWindowPos(self.top, ctypes.c_void_p(-1), 0, 0, 0, 0, 3)
        self.u.SetCursorPos(600, 400)
        self.click()
        for _ in range(10):
            self.tk.update()
            time.sleep(0.02)
        self.u.SetWindowPos(self.top, ctypes.c_void_p(-2), 0, 0, 0, 0, 3)
        self.text.focus_set()
        for _ in range(10):
            self.tk.update()
            time.sleep(0.02)
        self.text.delete("1.0", "end")
        self.clip = self.u.GetClipboardSequenceNumber()

    def click(self):
        self.u.mouse_event(2, 0, 0, 0, 0)
        self.u.mouse_event(4, 0, 0, 0, 0)

    def key(self, c):
        k = ord(c.upper())
        self.u.keybd_event(k, 0, 0, 0)
        self.u.keybd_event(k, 0, 2, 0)

    def look(self):
        global got
        self.tk.update()
        got = self.text.get("1.0", "end").strip()
        if self.u.GetClipboardSequenceNumber() != self.clip:
            note("the clipboard changed")
        if self.u.GetForegroundWindow() != self.top:
            note("it lost the focus")

        class P(ctypes.Structure):
            _fields_ = [("x", ctypes.c_long), ("y", ctypes.c_long)]

        p = P()
        self.u.GetCursorPos(ctypes.byref(p))
        if (p.x, p.y) != (600, 400):
            note("the pointer moved")
        for x, y in ((60, 200), (600, 400), (1000, 200), (400, 700), (900, 600)):
            self.u.WindowFromPoint.argtypes = [P]
            if self.u.GetAncestor(self.u.WindowFromPoint(P(x, y)), 2) != self.top:
                note("something came over it")


class Mac:
    def __init__(self):
        import subprocess
        self.run = lambda *a: subprocess.run(a, capture_output=True, text=True).stdout
        self.run("open", "-a", "TextEdit", __file__)
        time.sleep(4)
        self.front()

    def front(self):
        self.run("open", "-a", "TextEdit")
        time.sleep(1)

    def key(self, c):
        global got
        got += c

    def look(self):
        now = self.run("lsappinfo", "info", "-only", "name", self.run("lsappinfo", "front").strip())
        if "TextEdit" not in now:
            note("in front is " + now.strip())


asked = []


def read():
    for line in sys.stdin:
        asked.append(line.strip())
    asked.append("end")


beat, main = [time.time()], threading.get_native_id()


def watch():
    """Where the window stands, when it has stood still for three seconds."""
    import os
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    import stands
    told = 0
    while True:
        time.sleep(0.25)
        if time.time() - beat[0] < 3 or told == beat[0]:
            continue
        told = beat[0]
        print(f"STANDS still since {time.time() - told:.1f} s, {len(sent)} keys", file=sys.stderr, flush=True)
        for _ in range(2):
            try:
                stands.tell(main)
            except Exception as e:
                print("STANDS", repr(e), file=sys.stderr, flush=True)
            time.sleep(1)
        print("STANDS over" if beat[0] != told else "STANDS and goes on standing", file=sys.stderr, flush=True)


sent = ""
if sys.platform == "win32":
    threading.Thread(target=watch, daemon=True).start()
me = Windows() if sys.platform == "win32" else Mac() if sys.platform == "darwin" else X11()
print(json.dumps({"ready": True}), flush=True)
threading.Thread(target=read, daemon=True).start()
sent, last = "", 0
while True:
    beat[0] = time.time()
    if time.time() - last > 0.04:
        last = time.time()
        faulthandler.dump_traceback_later(30)
        c = "abcdefghijklmnopqrstuvwxyz"[len(sent) % 26]
        sent += c
        me.key(c)
    me.look()
    if asked:
        what = asked.pop(0)
        if what == "visit":
            me.click()
            print(json.dumps({"at": what}), flush=True)
            continue
        time.sleep(0.05)
        me.look()
        if got != sent:
            wrong.append(f"{len(sent)} keys were typed and {len(got)} arrived")
        said = json.dumps({"at": what, "keys": len(sent), "wrong": wrong})
        wrong, sent, got = [], "", ""
        # Told only once they are back: what comes next is not mixed with it.
        me.front()
        beat[0] = time.time()
        print(said, flush=True)
        if what == "end":
            break
    time.sleep(0.005)
