"""Does what a file says, line by line, and notes when: a notice that comes up
beside the window, a place that is red for a moment, another color of a window
that this one covers. `eye.py <file>`; the notes are in `<file>.log`."""
import sys
import time

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

GLib.set_prgname("desk-eye")
order, log = sys.argv[1], open(sys.argv[1] + ".log", "a", buffering=1)
done, red, notice, shade = 0, None, None, 0.2


def note(*what):
    log.write("%s %.1f\n" % (" ".join(map(str, what)), time.time() * 1000))


def board(area, c):
    c.set_source_rgb(1, 1, 1)
    c.paint()
    if red is not None:
        c.set_source_rgb(1, 0, 0)
        c.rectangle(*place(red))
        c.fill()


def place(n):
    return 20 + n % 8 * 60, 20 + n // 8 * 60, 20, 20


def back(area, c):
    c.set_source_rgb(shade, shade, 1)
    c.paint()


def flash(n, ms):
    global red
    red = n
    pane.queue_draw_area(*place(n))
    pane.get_window().process_updates(False)
    Gdk.flush()
    note("red", n, ms)
    GLib.timeout_add(ms, over, n, ms, priority=GLib.PRIORITY_HIGH)


def over(n, ms):
    global red
    red = None
    pane.queue_draw_area(*place(n))
    pane.get_window().process_updates(False)
    Gdk.flush()
    note("white", n, ms)
    return False


def toast(words):
    global notice
    notice = Gtk.Window(type=Gtk.WindowType.POPUP)
    notice.set_type_hint(Gdk.WindowTypeHint.NOTIFICATION)
    notice.add(Gtk.Label(label=words))
    notice.set_default_size(260, 80)
    notice.move(900, 700)
    notice.show_all()
    Gdk.flush()
    note("toast")


def look():
    global done, shade
    lines = open(order).read().split("\n")[:-1]
    for line in lines[done:]:
        done += 1
        what, _, rest = line.partition(" ")
        if what == "flash":
            flash(*map(int, rest.split()))
        elif what == "toast":
            toast(rest)
        elif what == "gone":
            notice.destroy()
        elif what == "behind":
            shade = float(rest)
            under.get_child().queue_draw()
            note("behind")
    return True


under = Gtk.Window(title="Desk behind")
under.add(Gtk.DrawingArea())
under.get_child().connect("draw", back)
under.set_default_size(300, 200)
under.move(200, 150)
under.show_all()
win = Gtk.Window(title="Desk eye")
win.set_default_size(560, 460)
win.connect("destroy", Gtk.main_quit)
pane = Gtk.DrawingArea()
pane.connect("draw", board)
win.add(pane)


def front():
    win.move(100, 60)
    win.show_all()
    win.present()
    GLib.timeout_add(5, look)
    return False


GLib.timeout_add(700, front)
Gtk.main()
