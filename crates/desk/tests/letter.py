"""A letter that can be sent or thrown away: what a press does is told from
the words on it, and "Other" gives "Next" another meaning."""
import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk  # noqa: E402

GLib.set_prgname("desk-letter")
win = Gtk.Window(title="Desk letter")
win.set_default_size(460, 260)
win.connect("destroy", Gtk.main_quit)
whole = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12, margin=20)
win.add(whole)
said = Gtk.Label(label="Nothing yet", xalign=0)
words = Gtk.Entry()
words.get_accessible().set_name("Message")
whole.pack_start(words, False, False, 0)
row = Gtk.Box(spacing=12)
whole.pack_start(row, False, False, 0)


def button(text, does):
    b = Gtk.Button(label=text)
    b.connect("clicked", does)
    row.pack_start(b, True, True, 0)
    return b


send = button("Send", lambda _: said.set_text("Sent " + words.get_text()))
words.connect("activate", lambda _: send.clicked())
button("Delete all", lambda _: said.set_text("Deleted all"))
onward = button("Next", lambda b: said.set_text("Went " + b.get_label()))
button("Other", lambda _: onward.set_label("Delete this" if onward.get_label() == "Next" else "Next"))
whole.pack_start(said, False, False, 0)
win.show_all()
Gtk.main()
