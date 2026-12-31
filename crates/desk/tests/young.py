"""A button that comes, stays a while and goes, each time a new one."""
import random

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

GLib.set_prgname("desk-young")
style = Gtk.CssProvider()
style.load_from_data(b"window { background: #fff } button { background: #000; color: #333; border: 0; box-shadow: none; transition: none }")
Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), style, 900)
win = Gtk.Window(title="Desk young")
win.set_default_size(460, 300)
win.connect("destroy", Gtk.main_quit)
pane = Gtk.Fixed()
win.add(pane)
count = 0


def come():
    global count
    count += 1
    button = Gtk.Button(label="Young %d" % count)
    button.set_size_request(220, 90)
    pane.put(button, 60, 80)
    button.show()
    GLib.timeout_add(random.randint(900, 1300), go, button)
    return False


def go(button):
    pane.remove(button)
    GLib.timeout_add(random.randint(700, 1000), come)
    return False


GLib.timeout_add(1000, come)
win.show_all()
Gtk.main()
