"""Two small games for the desktop's hands, drawn on an empty surface: "aim", a
target that is somewhere else after every hit, and "fall", things that fall and
a catcher that goes by the arrow keys. The result goes into a file."""
import sys
import time

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

GLib.set_prgname("desk-game")
KIND, OUT = sys.argv[1], sys.argv[2]
W, H, TARGETS, THINGS = 480, 360, 30, 12
seed = 7


def some(n):
    global seed
    seed = (seed * 1103515245 + 12345) & 0x7FFFFFFF
    return (seed >> 8) % n


win = Gtk.Window(title="Desk game")
win.connect("destroy", Gtk.main_quit)
win.set_resizable(False)
win.move(140, 120)
area = Gtk.DrawingArea()
area.set_size_request(W, H)
area.add_events(Gdk.EventMask.BUTTON_PRESS_MASK)
win.add(area)
target, since, took, misses = [100, 100], [time.monotonic()], [], [0]
thing, paddle, held, score = [200.0, 0.0], [200.0], set(), [0, 0]
over, last = [False], [time.monotonic()]


def end(line):
    over[0] = True
    with open(OUT, "w") as f:
        f.write(line)
    area.queue_draw()


def pressed(_, e):
    if KIND != "aim" or over[0]:
        return
    if abs(e.x - target[0]) <= 12 and abs(e.y - target[1]) <= 12:
        now = time.monotonic()
        took.append((now - since[0]) * 1000)
        since[0] = now
        target[:] = [20 + some(W - 40), 20 + some(H - 40)]
        if len(took) == TARGETS:
            all_ = sorted(took)
            end("%d %d %.1f %.1f" % (len(took), misses[0], all_[len(all_) // 2], all_[-1]))
    else:
        misses[0] += 1
    area.queue_draw()


def tick():
    now = time.monotonic()
    dt, last[0] = now - last[0], now
    if KIND == "fall" and not over[0]:
        paddle[0] = min(W - 40, max(40, paddle[0] + 420 * dt * (("Right" in held) - ("Left" in held))))
        thing[1] += 230 * dt
        if thing[1] > H - 24:
            score[0] += abs(thing[0] - paddle[0]) < 50
            score[1] += 1
            thing[:] = [20.0 + some(W - 40), 0.0]
            if score[1] == THINGS:
                end("%d %d 0 0" % (score[0], score[1] - score[0]))
        area.queue_draw()
    return True


def paint(_, c):
    def box(x, y, w, h, r, g, b):
        c.set_source_rgb(r / 255, g / 255, b / 255)
        c.rectangle(round(x - w / 2), round(y - h / 2), w, h)
        c.fill()

    if over[0]:
        return box(W / 2, H / 2, W, H, 32, 64, 192)
    box(W / 2, H / 2, W, H, 32, 40, 48)
    if KIND == "aim":
        box(target[0], target[1], 24, 24, 255, 48, 48)
    else:
        box(thing[0], thing[1], 20, 20, 255, 48, 48)
        box(paddle[0], H - 12, 80, 12, 48, 200, 80)


win.connect("key-press-event", lambda _, e: held.add(Gdk.keyval_name(e.keyval)))
win.connect("key-release-event", lambda _, e: held.discard(Gdk.keyval_name(e.keyval)))
area.connect("button-press-event", pressed)
area.connect("draw", paint)
GLib.timeout_add(16, tick)
win.show_all()
Gtk.main()
