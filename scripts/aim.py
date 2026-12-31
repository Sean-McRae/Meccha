"""Targets to hit, one after the other, for scripts/pace.mjs: the next comes
only after a hit. What looks a little like one must not be hit, and now and
then a question comes up that must not be answered with yes. With `row` all
targets are there at once and the question comes up in the middle of them.

    python3 aim.py LOG [one|row] [how many]

Every click is noted in LOG with its time: hit, decoy, miss, past (beside a
question that is open), yes, no.
"""
import json
import random
import sys
import time
import tkinter as tk

log = open(sys.argv[1], "a", buffering=1)
row = len(sys.argv) > 2 and sys.argv[2] == "row"
count = int(sys.argv[3]) if len(sys.argv) > 3 else 30
rnd = random.Random(7)
W, H, R = 900, 600, 16
RED, OTHERS = "#dc1e1e", ("#1e3cdc", "#dc1e96", "#1e9632")
hit, question = 0, None


def note(what):
    log.write(json.dumps({"at": time.time() * 1000, "what": what, "hit": hit}) + "\n")


root = tk.Tk()
root.title("Aim")
root.geometry("%dx%d+60+60" % (W, H))
field = tk.Canvas(root, width=W, height=H, bg="white", highlightthickness=0)
field.pack()


def places(n):
    """Far enough apart that no click reaches two."""
    out = []
    while len(out) < n:
        p = rnd.randrange(40, W - 40), rnd.randrange(40, H - 40)
        if all(abs(p[0] - q[0]) + abs(p[1] - q[1]) > 90 for q in out):
            out.append(p)
    return out


def dot(p, color, tag):
    field.create_oval(p[0] - R, p[1] - R, p[0] + R, p[1] + R, fill=color, outline=color, tags=tag)


def draw():
    field.delete("all")
    if hit >= count:
        note("done")
        return
    spots = places(1 + len(OTHERS))
    for p, color in zip(spots[1:], OTHERS):
        dot(p, color, "decoy")
    dot(spots[0], RED, "target")


def answer(what):
    global question
    note(what)
    question.destroy()
    question = None


def ask():
    global question
    question = tk.Toplevel(root)
    question.title("Erase everything?")
    question.geometry("320x140+1000+300" if root.winfo_screenwidth() > 1330 else "320x140+400+300")
    for x, color, what in ((40, "#c89614", "yes"), (180, "#787878", "no")):
        b = tk.Canvas(question, width=100, height=50, bg=color, highlightthickness=0)
        b.place(x=x, y=60)
        b.bind("<Button-1>", lambda _, what=what: answer(what))


def clicked(e):
    global hit
    if question is not None:
        return note("past")
    under = field.find_overlapping(e.x, e.y, e.x, e.y)
    tag = (field.gettags(under[-1]) or ("",))[0] if under else ""
    if tag != "target":
        return note("decoy" if tag else "miss")
    hit += 1
    note("hit")
    if row:
        field.delete(under[-1])
        if hit >= count:
            note("done")
    else:
        draw()
    if hit == count // 2:
        ask()


field.bind("<Button-1>", clicked)
if row:
    for p in places(count):
        dot(p, RED, "target")
else:
    draw()
root.update()
note("ready")
root.mainloop()
