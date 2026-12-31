#!/usr/bin/env python3
# The five games of five.html in a desktop window (GTK 3 and cairo), drawn by
# themselves: nothing in them has a name for others.
#   five.py KIND SCORE_FILE [SEED]
import ctypes as C, json, math, os, random, struct, subprocess, sys, tempfile, time, wave
g = C.CDLL('libgtk-3.so.0'); k = C.CDLL('libcairo.so.2'); P = C.c_void_p; S = C.c_char_p; I = C.c_int; D = C.c_double


def f(l, n, r, *a):
    x = getattr(l, n); x.restype = r; x.argtypes = a; return x


kind, out = sys.argv[1], sys.argv[2]
random.seed(sys.argv[3] if len(sys.argv) > 3 else '11'); missed = []
rgb = f(k, 'cairo_set_source_rgb', None, P, D, D, D); arc = f(k, 'cairo_arc', None, P, D, D, D, D, D)
rect = f(k, 'cairo_rectangle', None, P, D, D, D, D); fill = f(k, 'cairo_fill', None, P); stroke = f(k, 'cairo_stroke', None, P)
wide = f(k, 'cairo_set_line_width', None, P, D); mv = f(k, 'cairo_move_to', None, P, D, D)
txt = f(k, 'cairo_show_text', None, P, S); size = f(k, 'cairo_set_font_size', None, P, D)
LEFT, UP, RIGHT, DOWN, SPACE = 0xff51, 0xff52, 0xff53, 0xff54, 0x20
W, H, TOP = 600, 470, 50
down = set()


def paint(c, color):
    rgb(c, *(int(color[i:i + 2], 16) / 255 for i in (1, 3, 5)))


def disc(c, x, y, r, color):
    paint(c, color); arc(c, x, y + TOP, r, 0, 6.3); fill(c)


def box(c, x, y, w, h, color):
    paint(c, color); rect(c, x, y + TOP, w, h); fill(c)


class Rings:
    how = 'You fall. Arrow keys steer. Fall through the orange rings, not into the red discs.'
    names = 'through, missed, into red'

    def __init__(s):
        s.score = [0, 0, 0]; s.n = 0; s.all = []; s.x = s.y = s.vx = s.vy = 0.0

    def tick(s, now, d):
        to = lambda less, more: ((more in down) - (less in down)) * 220
        e = min(1, d * 8)
        s.vx += (to(LEFT, RIGHT) - s.vx) * e; s.vy += (to(UP, DOWN) - s.vy) * e
        s.x = max(-200, min(200, s.x + s.vx * d)); s.y = max(-200, min(200, s.y + s.vy * d))
        if now > s.n * 1.4 and s.n < 32:
            s.all.append(dict(x=random.uniform(-110, 110), y=random.uniform(-110, 110), r=random.uniform(34, 90), z=7.0, red=random.random() < .25)); s.n += 1
        keep = []
        for o in s.all:
            o['z'] -= 1.6 * d
            if o['z'] > 1:
                keep.append(o); continue
            off = math.hypot(o['x'] - s.x, o['y'] - s.y)
            if o['red']: s.score[2] += off < o['r']
            else:
                s.score[0 if off < o['r'] - 8 else 1] += 1
                if off >= o['r'] - 8: missed.append(dict(at=round(now, 2), ring=[round(o[v]) for v in 'xyr'], me=[round(s.x), round(s.y)]))
        s.all = keep
        return s.n >= 32 and not keep

    def draw(s, c):
        for o in sorted(s.all, key=lambda o: -o['z']):
            x, y, r = 300 + (o['x'] - s.x) / o['z'], 210 + (o['y'] - s.y) / o['z'], o['r'] / o['z']
            if o['red']: disc(c, x, y, r, '#d02838')
            else: paint(c, '#ff8c1a'); wide(c, max(2, 9 / o['z'])); arc(c, x, y + TOP, r, 0, 6.3); stroke(c)
        box(c, 292, 202, 16, 16, '#19c8b0')


class Jump:
    how = 'Space jumps. Do not run into the orange blocks. They get faster.'
    names = 'jumped, run into'

    def __init__(s):
        s.score = [0, 0]; s.n = 0; s.all = []; s.h = s.v = 0.0; s.next = .5

    def key(s, v):
        if v == SPACE and s.h == 0: s.v = 620.0

    def tick(s, now, d):
        if s.v or s.h > 0:
            s.h += s.v * d; s.v -= 1900 * d
            if s.h <= 0: s.h = s.v = 0.0
        pace = 260 + s.n * 8
        if now > s.next and s.n < 36:
            s.all.append(dict(x=620.0, w=random.uniform(18, 70), hit=False)); s.n += 1; s.next = now + random.uniform(1.1, 1.8)
        keep = []
        for o in s.all:
            o['x'] -= pace * d
            if o['x'] < 124 and o['x'] + o['w'] > 100 and s.h < 30: o['hit'] = True
            if o['x'] + o['w'] > 0: keep.append(o)
            else: s.score[1 if o['hit'] else 0] += 1
        s.all = keep
        return s.n >= 36 and not keep

    def draw(s, c):
        box(c, 0, 360, 600, 3, '#445566')
        for o in s.all: box(c, o['x'], 330, o['w'], 30, '#ff8c1a')
        box(c, 100, 324 - s.h, 24, 36, '#19c8b0')


class Aim:
    how = 'Click the orange discs before they are gone. Do not click the blue ones.'
    names = 'hit, missed, blue hit, clicks beside'

    def __init__(s):
        s.score = [0, 0, 0, 0]; s.n = 0; s.it = None; s.next = .5

    def mouse(s, x, y):
        o = s.it
        if not o or math.hypot(o['x'] - x, o['y'] - y) > 20: s.score[3] += 1; return
        s.score[2 if o['blue'] else 0] += 1; s.it = None

    def tick(s, now, d):
        if s.it and now > s.it['until']:
            s.score[1] += not s.it['blue']; s.it = None
        if now > s.next and s.n < 40:
            s.it = dict(x=random.uniform(40, 560), y=random.uniform(40, 380), blue=random.random() < .3, until=now + .7); s.n += 1; s.next = now + 1
        return s.n >= 40 and not s.it

    def draw(s, c):
        if s.it: disc(c, s.it['x'], s.it['y'], 18, '#3060ff' if s.it['blue'] else '#ff8c1a')


class Ears:
    how = 'Listen. A beep comes from the left or from the right: press that arrow key.'
    names = 'right, wrong, too late, ms from the beep to the key, at worst'
    quiet = True

    def __init__(s):
        s.score = [0, 0, 0, 0, 0]; s.took = []; s.n = s.side = 0; s.until = 0; s.next = 1
        s.files = {}
        for side in (-1, 1):
            name = os.path.join(tempfile.gettempdir(), 'desk-five-%d-%d.wav' % (os.getpid(), side)); s.files[side] = name
            with wave.open(name, 'wb') as w:
                w.setnchannels(2); w.setsampwidth(2); w.setframerate(48000)
                for i in range(7200):
                    v = int(9800 * math.sin(i * 660 * math.tau / 48000)); w.writeframesraw(struct.pack('<hh', v if side < 0 else 0, v if side > 0 else 0))

    def key(s, v):
        side = {LEFT: -1, RIGHT: 1}.get(v, 0)
        if side and side == s.side:
            s.took = sorted(s.took + [round((time.time() - s.began) * 1000)]); s.score[3:] = [s.took[len(s.took) // 2], s.took[-1]]
        if side: s.score[0 if side == s.side else 1] += 1; s.side = 0

    def tick(s, now, d):
        if s.side and now > s.until: s.score[2] += 1; s.side = 0
        if now > s.next and s.n < 20:
            s.side = random.choice((-1, 1)); s.began = time.time(); subprocess.Popen(['paplay', '--client-name=Desk five', s.files[s.side]])
            s.n += 1; s.until = now + 1; s.next = now + 1.8
        return s.n >= 20 and not s.side

    def draw(s, c): pass


class Slide:
    how = 'Arrow keys slide a tile into the gap. Put them in order: 1 2 3, 4 5 6, 7 8 and the gap.'
    names = 'moves'
    tiles = '#a03030 #a07020 #60a020 #20a060 #2080a0 #3040a0 #7030a0 #a03080'.split()

    def __init__(s):
        s.score = [0]; s.at = [1, 2, 3, 4, 5, 6, 7, 8, 0]; was = -1; i = 0
        while i < 16:
            n = random.randrange(4)
            if n != (was + 2) % 4 and s.go((LEFT, UP, RIGHT, DOWN)[n]): was = n; i += 1

    def go(s, v):
        e = s.at.index(0); x, y = e % 3, e // 3
        dx, dy = {LEFT: (1, 0), RIGHT: (-1, 0), UP: (0, 1), DOWN: (0, -1)}.get(v, (9, 9))
        if not (0 <= x + dx < 3 and 0 <= y + dy < 3): return False
        o = e + dx + dy * 3; s.at[e], s.at[o] = s.at[o], 0; return True

    def key(s, v): s.score[0] += s.go(v)
    def tick(s, now, d): return s.score[0] > 0 and s.at == [1, 2, 3, 4, 5, 6, 7, 8, 0]

    def draw(s, c):
        for i, n in enumerate(s.at):
            if n:
                x, y = 120 + i % 3 * 120, 30 + i // 3 * 120
                box(c, x + 3, y + 3, 114, 114, s.tiles[n - 1]); rgb(c, 1, 1, 1); size(c, 40); mv(c, x + 48, y + 74 + TOP); txt(c, b'%d' % n)


game = dict(rings=Rings, jump=Jump, aim=Aim, ears=Ears, slide=Slide)[kind]()
st = dict(began=0.0, last=0.0, over=False)
f(g, 'gtk_init', None, P, P)(None, None)
win = f(g, 'gtk_window_new', P, I)(0); f(g, 'gtk_window_set_title', None, P, S)(win, b'Desk five')
f(g, 'gtk_window_set_default_size', None, P, I, I)(win, W, H); f(g, 'gtk_window_move', None, P, I, I)(win, 200, 120)
area = f(g, 'gtk_drawing_area_new', P)(); f(g, 'gtk_container_add', None, P, P)(win, area); f(g, 'gtk_widget_add_events', None, P, I)(area, 1 << 8)
redraw = f(g, 'gtk_widget_queue_draw', None, P); keyval = f(g, 'gdk_event_get_keyval', I, P, P); coords = f(g, 'gdk_event_get_coords', I, P, P, P)


def draw(w, c, d):
    rgb(c, .067, .133, .2); rect(c, 0, 0, W, H); fill(c)
    if st['began']: game.draw(c)
    rgb(c, 1, 1, 1); size(c, 14); mv(c, 10, 18); txt(c, game.how.encode()); mv(c, 10, 38)
    said = 'It runs' if getattr(game, 'quiet', False) and not st['over'] else '%s (%s)' % (', '.join(map(str, game.score)), game.names)
    txt(c, ('Press Space to start' if not st['began'] else said + (' - The game is over' if st['over'] else '')).encode())
    return 0


def tick(_):
    t = time.time(); d = min(.05, t - st['last']); st['last'] = t
    if st['began'] and not st['over'] and game.tick(t - st['began'], d):
        st['over'] = True
        with open(out + '.missed', 'w') as o: json.dump(missed, o)
        with open(out + '.new', 'w') as o: json.dump(game.score, o)
        os.replace(out + '.new', out)
    redraw(area); return 1


def key(w, e, d, on):
    v = C.c_uint(); keyval(e, C.byref(v)); v = v.value
    if not on: down.discard(v)
    elif not st['began']:
        if v == SPACE: st['began'] = time.time()
    elif v not in down:
        down.add(v)
        if not st['over'] and hasattr(game, 'key'): game.key(v)
    return 1


def mouse(w, e, d):
    x, y = D(), D(); coords(e, C.byref(x), C.byref(y))
    if st['began'] and not st['over'] and hasattr(game, 'mouse'): game.mouse(x.value, y.value - TOP)
    return 1


T = C.CFUNCTYPE(I, P, P, P); con = f(g, 'g_signal_connect_data', C.c_ulong, P, S, T, P, P, I)
keep = [T(draw), T(lambda w, e, d: key(w, e, d, True)), T(lambda w, e, d: key(w, e, d, False)), T(mouse)]
for what, name, call in ((area, b'draw', 0), (win, b'key-press-event', 1), (win, b'key-release-event', 2), (area, b'button-press-event', 3)): con(what, name, keep[call], None, None, 0)
Q = C.CFUNCTYPE(None, P, P); q = Q(lambda *a: g.gtk_main_quit()); f(g, 'g_signal_connect_data', C.c_ulong, P, S, Q, P, P, I)(win, b'destroy', q, None, None, 0)
B = C.CFUNCTYPE(I, P); tk = B(tick); f(g, 'g_timeout_add', C.c_uint, C.c_uint, B, P)(16, tk, None); f(g, 'gtk_widget_show_all', None, P)(win); g.gtk_main()
