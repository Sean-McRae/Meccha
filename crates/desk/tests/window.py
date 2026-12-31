"""A small window to try the desktop's hands on, of GTK's own controls."""
import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk  # noqa: E402

GLib.set_prgname("desk-test")
win = Gtk.Window(title="Desk test")
win.set_default_size(640, 520)
win.connect("destroy", Gtk.main_quit)
grid = Gtk.Grid(column_spacing=12, row_spacing=10, margin=16)
win.add(grid)
said = Gtk.Label(label="Nothing yet", xalign=0)


def field(row, text, widget):
    label = Gtk.Label(label=text, xalign=0)
    label.set_mnemonic_widget(widget)
    widget.get_accessible().set_name(text.rstrip(":"))
    grid.attach(label, 0, row, 1, 1)
    grid.attach(widget, 1, row, 1, 1)
    return widget


name = field(0, "Name:", Gtk.Entry())
greet = Gtk.Button(label="Greet")
greet.connect("clicked", lambda _: said.set_text("Hello " + name.get_text()))
grid.attach(greet, 2, 0, 1, 1)
loud = Gtk.CheckButton(label="Loud")
loud.connect("toggled", lambda b: said.set_text("Loud on" if b.get_active() else "Loud off"))
grid.attach(loud, 0, 1, 2, 1)


def ask(_):
    d = Gtk.MessageDialog(transient_for=win, modal=True, buttons=Gtk.ButtonsType.YES_NO, text="Go on with it?", title="Question")
    d.connect("response", lambda d, r: (said.set_text("Said yes" if r == Gtk.ResponseType.YES else "Said no"), d.destroy()))
    d.show_all()


more = Gtk.Button(label="Ask me")
more.connect("clicked", ask)
grid.attach(more, 2, 1, 1, 1)
color = field(2, "Color:", Gtk.ComboBoxText())
for c in ("Red", "Green", "Blue"):
    color.append_text(c)
color.connect("changed", lambda c: said.set_text("Color " + (c.get_active_text() or "none")))
field(3, "Password:", Gtk.Entry(visibility=False))
rows = Gtk.ListStore(str)
for i in range(1, 41):
    rows.append([{1: "Apple", 2: "Banana", 3: "Cherry"}.get(i, "Fruit %d" % i)])
fruits = Gtk.TreeView(model=rows)
fruits.append_column(Gtk.TreeViewColumn("Fruits", Gtk.CellRendererText(), text=0))


def took(s):
    model, it = s.get_selected()
    if it:
        said.set_text("Took " + model[it][0])


fruits.get_selection().unselect_all()
fruits.get_selection().connect("changed", took)
box = Gtk.ScrolledWindow(min_content_height=140, min_content_width=180)
box.add(fruits)
grid.attach(box, 0, 4, 1, 1)
notes = Gtk.TextView()
notes.get_accessible().set_name("Notes")
box = Gtk.ScrolledWindow(min_content_height=140, min_content_width=300, hexpand=True)
box.add(notes)
grid.attach(box, 1, 4, 2, 1)
grid.attach(said, 0, 5, 3, 1)
win.show_all()
Gtk.main()
