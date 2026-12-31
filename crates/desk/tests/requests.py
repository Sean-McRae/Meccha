"""Requests that come in on top, one every 700 ms, each with a field and a
button called like all the others. "kept": every row has controls of its own
that move down. "reused": the controls stay where they are, and the next
request gets them. What was really done is written to a file. "wild": not in a
beat, but after 200 to 1500 ms, and no more than 14 rows; it can be paused.
"quick": the same after 70 to 150 ms. "crowd": "kept" with ninety rows, which
take long to read. "still": no new rows, only a clock and a progress bar go
on. Which row is on top is written to the file too, once it is."""
import random
import sys

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk  # noqa: E402

kind, out, beat = sys.argv[1], sys.argv[2], sys.argv[3]
wild = beat != "steady"
between = (70, 150) if beat == "quick" else (200, 1500) if wild else (700, 700)
many, most = (90, 90) if kind == "crowd" else (10, 14)
coming = 140 if kind == "crowd" else 40
chance = random.Random(7)
GLib.set_prgname("desk-requests")
win = Gtk.Window(title="Desk requests")
win.set_default_size(460, 600)
win.connect("destroy", Gtk.main_quit)
pane = Gtk.ScrolledWindow()
whole = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
pane.add(whole)
outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
clock, bar, pause = Gtk.Label(label="0.0 s"), Gtk.ProgressBar(), Gtk.ToggleButton(label="Pause")
outer.pack_start(pane, True, True, 0)
for one in [clock, bar] if kind == "still" else [pause] if wild else []:
    outer.pack_start(one, False, False, 0)
win.add(outer)
own = False


def did(what):
    with open(out, "a") as f:
        f.write(what + "\n")


class Row:
    def __init__(self, request):
        self.request = request
        self.box = Gtk.Box(spacing=12)
        self.words = Gtk.Label(label="", xalign=0)
        self.words.set_size_request(100, -1)
        self.note = Gtk.Entry()
        self.note.get_accessible().set_name("Note")
        self.yes = Gtk.Button(label="Accept")
        for w in (self.words, self.note, self.yes):
            self.box.pack_start(w, False, False, 0)
        self.show(request)
        self.note.connect("changed", self.wrote)
        self.yes.connect("clicked", lambda _: did("accept %d" % self.request["n"]))

    def show(self, request):
        self.request = request
        self.words.set_text("Request %d" % request["n"])
        self.note.set_text(request["note"])

    def wrote(self, _):
        if not own:
            self.request["note"] = self.note.get_text()
            did("note %d" % self.request["n"])


requests = [{"n": n, "note": ""} for n in range(coming - 1, coming - 1 - many, -1)]
rows = [Row(r) for r in requests]
for row in rows:
    whole.pack_start(row.box, False, False, 0)
did("top %d" % (coming - 1))


def turn():
    turn.at += 1
    clock.set_text("%.1f s" % (turn.at / 10))
    bar.set_fraction(turn.at % 100 / 100)
    return True


turn.at = 0


def tick():
    global coming, own
    if pause.get_active():
        GLib.timeout_add(200, tick)
        return False
    request = {"n": coming, "note": ""}
    coming += 1
    if kind != "reused":
        row = Row(request)
        whole.pack_start(row.box, False, False, 0)
        whole.reorder_child(row.box, 0)
        row.box.show_all()
        rows.insert(0, row)
        if wild and len(rows) > most:
            whole.remove(rows.pop().box)
    else:
        requests.insert(0, request)
        own = True
        for row, r in zip(rows, requests):
            row.show(r)
        own = False
    did("top %d" % request["n"])
    GLib.timeout_add(chance.randint(*between), tick)
    return False


GLib.timeout_add(*((100, turn) if kind == "still" else (700, tick)))
win.show_all()
Gtk.main()
