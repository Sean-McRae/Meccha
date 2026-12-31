"""A window with very many controls: rows of a text, a field and a button, far
more than can be seen. many.py <rows> <beat>: so many milliseconds until one
more comes in on top, for ever; 0: none comes. The title says which row is on
top and how many can be seen whole, what the window itself knows of it, or
which one was accepted."""
import sys

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk  # noqa: E402

many, beat = int(sys.argv[1]), int(sys.argv[2])
GLib.set_prgname("desk-many")
win = Gtk.Window(title="Desk many")
win.set_default_size(460, 600)
win.connect("destroy", Gtk.main_quit)
pane = Gtk.ScrolledWindow()
whole = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
pane.add(whole)
win.add(pane)


def row(n):
    box = Gtk.Box(spacing=12)
    words = Gtk.Label(label="Request %d" % n, xalign=0)
    words.set_size_request(100, -1)
    note = Gtk.Entry()
    note.get_accessible().set_name("Note")
    yes = Gtk.Button(label="Accept")
    yes.connect("clicked", lambda _: win.set_title("Desk many: accepted %d" % n))
    for w in (words, note, yes):
        box.pack_start(w, False, False, 0)
    whole.pack_start(box, False, False, 0)
    return box


def truth():
    height, seen = pane.get_allocated_height(), 0
    for box in whole.get_children():
        at = box.get_allocation()
        if at.y < 0 or at.y + at.height > height:
            break
        seen += 1
    return seen


def come():
    global many
    seen = truth()
    many += 1
    box = row(many)
    whole.reorder_child(box, 0)
    box.show_all()
    win.set_title("Desk many %d %d" % (many, seen))
    return True


for n in range(many, 0, -1):
    row(n)
if beat:
    GLib.timeout_add(beat, come)
win.show_all()
GLib.timeout_add(500, lambda: win.set_title("Desk many %d %d" % (many, truth())))
Gtk.main()
