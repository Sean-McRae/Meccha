"""Where a thread of this program stands on Windows, should it stand still:
what its window is in the middle of, whom it waits for, and the calls of the
system it is in."""
import ctypes, sys
from ctypes import wintypes as w


def names(k, at):
    """`module!function+offset`, by what the module gives out."""
    base, path = ctypes.c_void_p(), ctypes.create_unicode_buffer(300)
    if not k.GetModuleHandleExW(6, ctypes.c_void_p(at), ctypes.byref(base)):
        return hex(at)
    k.GetModuleFileNameW(base, path, 300)
    b = base.value
    u32 = lambda p: ctypes.c_uint32.from_address(p).value
    best = (0, "?")
    exports = u32(b + u32(b + 0x3C) + 24 + 112)
    if exports:
        d = b + exports
        funcs, heads, places = (b + u32(d + o) for o in (28, 32, 36))
        for i in range(u32(d + 24)):
            f = u32(funcs + 4 * ctypes.c_uint16.from_address(places + 2 * i).value)
            if best[0] < f <= at - b:
                best = (f, ctypes.string_at(b + u32(heads + 4 * i)).decode())
    return f"{path.value.rsplit(chr(92), 1)[-1]}!{best[1]}+{at - b - best[0]:#x}"


def window(u, h):
    """Title, class and owner of a window, without asking it."""
    title, kind, pid = ctypes.create_unicode_buffer(200), ctypes.create_unicode_buffer(200), w.DWORD()
    u.InternalGetWindowText(w.HWND(h), title, 200)
    u.GetClassNameW(w.HWND(h), kind, 200)
    tid = u.GetWindowThreadProcessId(w.HWND(h), ctypes.byref(pid))
    return f"{h} {title.value!r} {kind.value} of {pid.value}/{tid}"


class Gui(ctypes.Structure):
    _fields_ = [("size", w.DWORD), ("flags", w.DWORD)] + [(n, w.HWND) for n in ("active", "focus", "capture", "menu", "moving", "caret")] + [("rect", w.RECT)]


class Node(ctypes.Structure):
    _fields_ = [("kind", w.DWORD), ("status", w.DWORD), ("rest", ctypes.c_ubyte * 272)]


def chain(tid):
    a, n, cycle, nodes = ctypes.WinDLL("advapi32"), w.DWORD(16), w.BOOL(), (Node * 16)()
    a.OpenThreadWaitChainSession.restype = ctypes.c_void_p
    s = ctypes.c_void_p(a.OpenThreadWaitChainSession(0, None))
    if not a.GetThreadWaitChain(s, None, 7, tid, ctypes.byref(n), nodes, ctypes.byref(cycle)):
        return f"not told ({ctypes.GetLastError()})"
    kinds = "? critical-section sent-message mutex alpc com thread-wait process-wait thread com-activation unknown socket smb".split()
    states = "? no-access running blocked pid-only pid-only-rpcss owned not-owned abandoned unknown error".split()
    out = []
    for x in nodes[: n.value]:
        four = (w.DWORD * 4).from_buffer(x.rest)
        more = f" {four[0]}/{four[1]} waits {four[2]} ms" if x.kind == 8 else ""
        out.append(f"{kinds[x.kind] if x.kind < len(kinds) else x.kind}:{states[x.status] if x.status < len(states) else x.status}{more}")
    return " -> ".join(out) + (" (a ring)" if cycle.value else "")


def calls(tid):
    # These keep Python's lock: a thread stopped while it held it would leave
    # this one waiting for good.
    n, k = ctypes.PyDLL("ntdll"), ctypes.PyDLL("kernel32")
    n.RtlLookupFunctionEntry.restype = ctypes.c_void_p
    n.RtlLookupFunctionEntry.argtypes = [ctypes.c_uint64, ctypes.c_void_p, ctypes.c_void_p]
    n.RtlVirtualUnwind.argtypes = [w.DWORD, ctypes.c_uint64, ctypes.c_uint64] + [ctypes.c_void_p] * 5
    k.OpenThread.restype = ctypes.c_void_p
    t = ctypes.c_void_p(k.OpenThread(0x4A, False, tid))
    room = ctypes.create_string_buffer(1232 + 16)
    c = (ctypes.addressof(room) + 15) & ~15
    q = lambda o: ctypes.c_uint64.from_address(c + o)
    ctypes.c_uint32.from_address(c + 0x30).value = 0x10000B
    base, data, frame = ctypes.c_uint64(), ctypes.c_void_p(), ctypes.c_uint64()
    got = [0] * 60
    k.SuspendThread(t)
    k.GetThreadContext(t, ctypes.c_void_p(c))
    for i in range(60):
        pc = q(0xF8).value
        if pc < 65536:
            break
        got[i] = pc
        f = n.RtlLookupFunctionEntry(pc, ctypes.byref(base), None)
        if f:
            n.RtlVirtualUnwind(0, base.value, pc, ctypes.c_void_p(f), ctypes.c_void_p(c), ctypes.byref(data), ctypes.byref(frame), None)
        else:
            q(0xF8).value = ctypes.c_uint64.from_address(q(0x98).value).value
            q(0x98).value += 8
    k.ResumeThread(t)
    return [pc for pc in got if pc]


def tell(tid, out=sys.stderr):
    u, k = ctypes.WinDLL("user32"), ctypes.WinDLL("kernel32")
    k.GetModuleHandleExW.argtypes = [w.DWORD, ctypes.c_void_p, ctypes.c_void_p]
    k.GetModuleFileNameW.argtypes = [ctypes.c_void_p, ctypes.c_wchar_p, w.DWORD]
    u.GetForegroundWindow.restype = ctypes.c_void_p
    u.GetAsyncKeyState.restype = ctypes.c_short
    say = lambda what: print("STANDS " + what, file=out, flush=True)
    g = Gui(size=ctypes.sizeof(Gui))
    u.GetGUIThreadInfo(tid, ctypes.byref(g))
    say(f"thread {tid} flags {g.flags:#x} (1 caret 2 moving 4 menu 8 system menu 10 popup); " + "; ".join(f"{n}: {window(u, getattr(g, n))}" for n in ("active", "focus", "capture", "menu", "moving") if getattr(g, n)))
    front = u.GetForegroundWindow()
    say(f"in front: {window(u, front) if front else None}; held keys: {[i for i in range(1, 255) if u.GetAsyncKeyState(i) < 0]}")
    say("waits for: " + chain(tid))
    for i, c in enumerate(calls(tid)):
        name = names(k, c)
        say(f"{i:2} {name}")
        if "!" not in name:
            break  # in no module: from here on it is only guessed
