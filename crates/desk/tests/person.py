"""Presses a key as the person does, and lets it go: on Linux by the keyboard
of the server, not by XTEST, which Meccha uses; on Windows without Meccha's
mark. person.py <letter>"""
import ctypes as c
import re
import subprocess
import sys

letter = sys.argv[1]
if sys.platform == "win32":
    for flags in (0, 2):
        c.windll.user32.keybd_event(ord(letter.upper()), 0, flags, 0)
else:
    x, t, xi = c.CDLL("libX11.so.6"), c.CDLL("libXtst.so.6"), c.CDLL("libXi.so.6")
    x.XOpenDisplay.restype = xi.XOpenDevice.restype = c.c_void_p
    d = c.c_void_p(x.XOpenDisplay(None))
    listed = subprocess.run(["xinput", "list"], capture_output=True, text=True).stdout
    keyboard = int(re.search(r"Xvfb keyboard\s+id=(\d+)", listed)[1])
    device = c.c_void_p(xi.XOpenDevice(d, c.c_ulong(keyboard)))
    key = x.XKeysymToKeycode(d, c.c_ulong(ord(letter)))
    for down in (1, 0):
        t.XTestFakeDeviceKeyEvent(d, device, key, down, None, 0, c.c_ulong(0))
        x.XSync(d, 0)
