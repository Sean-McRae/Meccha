"""What is held down on an X11 desktop, and where Meccha's pointer is unless it
rests in the last corner."""
import ctypes as c
import re
import subprocess

x, xi = c.CDLL("libX11.so.6"), c.CDLL("libXi.so.6")
x.XOpenDisplay.restype = c.c_void_p
x.XDefaultRootWindow.restype = c.c_ulong


class Buttons(c.Structure):
    _fields_ = [("len", c.c_int), ("mask", c.POINTER(c.c_ubyte))]


class Four(c.Structure):
    _fields_ = [(n, c.c_int) for n in ("base", "latched", "locked", "effective")]


display = c.c_void_p(x.XOpenDisplay(None))
root = c.c_ulong(x.XDefaultRootWindow(display))
major, minor = c.c_int(2), c.c_int(2)
xi.XIQueryVersion(display, c.byref(major), c.byref(minor))
corner = (x.XDisplayWidth(display, 0) - 1, x.XDisplayHeight(display, 0) - 1)
known = subprocess.run(["xinput", "list"], capture_output=True, text=True, check=True).stdout
for name, number in re.findall(r"(Virtual core pointer|Meccha pointer)\s+id=(\d+)", known):
    windows, at = [c.c_ulong(), c.c_ulong()], [c.c_double() for _ in range(4)]
    buttons, mods, group = Buttons(), Four(), Four()
    xi.XIQueryPointer(display, int(number), root, *map(c.byref, windows + at), c.byref(buttons), c.byref(mods), c.byref(group))
    if mods.base or any(buttons.mask[i] for i in range(buttons.len)):
        print(f"{name}: modifiers {mods.base}, buttons {[buttons.mask[i] for i in range(buttons.len)]} =down")
    place = (int(at[0].value), int(at[1].value))
    if name.startswith("Meccha") and place != corner:
        print(f"{name}: at {place}")
