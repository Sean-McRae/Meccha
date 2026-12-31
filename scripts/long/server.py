#!/usr/bin/env python3
"""Two made-up long tasks in which every finding rests on earlier ones.

  python3 server.py world|numbers SEED [PORT]   serves the task on 127.0.0.1
  python3 server.py check                       proves that every task can be done

The task is spoken to with one line of text per request:
  curl -s --data 'north; talk' http://127.0.0.1:8731/
GET /score tells how far it is and what was asked twice. All of it depends on
the seed alone, so two ways of working can be held against each other.
"""
import json, random, sys
from collections import deque
from http.server import BaseHTTPRequestHandler, HTTPServer

SIDES = {"north": (0, -1), "south": (0, 1), "west": (-1, 0), "east": (1, 0)}
BACK = {"north": "south", "south": "north", "west": "east", "east": "west"}


def names(r, count, ends):
    a = "Bra Cor Dun Eld Fen Gar Hol Ist Jor Kel Lum Mor Nev Osk Pel Quil Ros Sul Tor Ulm Vex Wyn Yar Zel".split()
    b = "a e i o u an el or im us".split()
    every = [x + y + z for x in a for y in b for z in ends]
    return r.sample(every, count)


class World:
    """Eight keepers behind gates. Which kind of creature beats which is found
    by trying or by asking people, of whom some are always wrong."""

    KINDS = ["ember", "tide", "moss", "stone", "gale", "frost"]
    MOST = 1500

    def __init__(self, seed):
        r = random.Random(f"world {seed}")
        self.name = "world"
        w, h = 9, 7
        cells = [(x, y) for x in range(w) for y in range(h)]
        title = dict(zip(cells, names(r, len(cells), ["ton", "ford", "mere", "wick", "holt"])))
        # A tree of ways through all places, and some more that close circles.
        start = (r.randrange(w), r.randrange(h))
        seen, ways, stack = [start], set(), [start]
        while stack:
            at = stack[-1]
            to = [(s, (at[0] + d[0], at[1] + d[1])) for s, d in SIDES.items()]
            to = [(s, p) for s, p in to if p in title and p not in seen]
            if not to:
                stack.pop()
                continue
            _, p = r.choice(to)
            ways.add(frozenset((at, p)))
            seen.append(p)
            stack.append(p)
        for x, y in cells:
            for p in ((x + 1, y), (x, y + 1)):
                if p in title and r.random() < 0.12:
                    ways.add(frozenset(((x, y), p)))
        self.exits = {title[c]: {} for c in cells}
        for way in ways:
            a, b = tuple(way)
            for s, d in SIDES.items():
                if (a[0] + d[0], a[1] + d[1]) == b:
                    self.exits[title[a]][s] = title[b]
                    self.exits[title[b]][BACK[s]] = title[a]
        self.start = title[start]
        order = self.reach(self.start, set())
        # Each kind beats two others, in a circle that is not told.
        ring = self.KINDS[:]
        r.shuffle(ring)
        self.beats = {k: {ring[(i + 1) % 6], ring[(i + 2) % 6]} for i, k in enumerate(ring)}
        people = names(r, 40, ["da", "ric", "na", "mo"])
        tools = ["lantern", "rope", "raft", "axe", "bell", "map piece", "copper key", "silver key"]
        r.shuffle(tools)
        # Gates cut the tree into nine parts, one behind the other.
        n = len(order)
        cuts = [order[int(n * (i + 1) / 9.0)] for i in range(8)]
        self.gates, self.keepers, self.things, self.people, self.creatures = {}, {}, {}, {}, {}
        for i, place in enumerate(cuts):
            before = self.parent[place]
            if frozenset((before, place)) not in self.gates:
                self.gates[frozenset((before, place))] = tools[i]
        free = [p for p in order if p != self.start]
        r.shuffle(free)
        parts = self.parts()
        self.goals = 0
        wild = self.KINDS[:]
        r.shuffle(wild)
        used = set()

        def spot(limit, avoid=()):
            pick = [p for p in free if parts[p] <= limit and p not in used and p not in avoid]
            pick.sort(key=lambda p: -parts[p])
            return r.choice(pick[: max(4, len(pick) // 2)])

        caught = []
        for i in range(8):
            if i < 6:
                p = spot(i)
                self.creatures[p] = wild[i]
                used.add(p)
                caught.append(wild[i])
            strong = sorted({v for k in caught for v in self.beats[k]})
            if i < 8:
                p = spot(i)
                used.add(p)
                self.keepers[p] = {"name": people.pop(), "kind": r.choice(strong), "gives": tools[i], "beaten": False}
                self.goals += 1
        # What people say: true from most, always false from some.
        liars = 0
        while people and free:
            p = free.pop()
            if p in used:
                continue
            false = liars < 6 and r.random() < 0.35
            liars += false
            who, said = people.pop(), []
            for _ in range(2):
                a = r.choice(self.KINDS)
                b = r.choice([k for k in self.KINDS if (k in self.beats[a]) != false and k != a])
                said.append(f"{a} beats {b}")
            k = r.choice(sorted(self.keepers))
            other = r.choice([q for q in sorted(self.keepers) if q != k])
            said.append(f"{self.keepers[k]['name']} keeps the {self.keepers[k]['gives']} at {other if false else k}")
            self.people[p] = (who, said)
        self.parts_of = parts
        self.at, self.bag, self.team, self.steps = self.start, set(), set(), 0
        self.heard, self.asked, self.again, self.lost, self.lost_again, self.fought = {}, {}, 0, 0, 0, set()

    def reach(self, start, bag, gates=None):
        gates = gates or {}
        self.parent, order, todo = {start: None}, [start], deque([start])
        while todo:
            p = todo.popleft()
            for q in sorted(self.exits[p].values()):
                need = gates.get(frozenset((p, q)))
                if q not in self.parent and (not need or need in bag):
                    self.parent[q] = p
                    order.append(q)
                    todo.append(q)
        return order

    def parts(self):
        """Behind how many gates each place lies."""
        bag, out = set(), {}
        for i in range(20):
            for p in self.reach(self.start, bag, self.gates):
                out.setdefault(p, i)
            edge = [need for way, need in self.gates.items() if need not in bag and any(p in out for p in way)]
            if len(out) == len(self.exits) or not edge:
                break
            # The gate opened next is the one whose tool is given first.
            bag.add(min(edge, key=lambda t: list(self.gates.values()).index(t)))
        return out

    INTRO = ("You are in a land of places joined by ways. Eight keepers each hold a tool. Beat all of them.\n"
             "Orders, several in one request with ; between them (at most 12): look, north, south, east, west, talk, "
             "catch, fight KIND (one of yours), bag.\nA way may need a tool. Each keeper has one creature; yours wins only "
             "if its kind beats that kind. After a lost fight you wake at the beginning. Not everybody tells the truth, "
             "but whoever lies always lies. There is no map. You have %d steps.") % MOST

    def scene(self):
        p, out = self.at, [f"You are at {self.at}. Ways: {', '.join(sorted(self.exits[self.at]))}."]
        if p in self.people:
            out.append(f"{self.people[p][0]} is here.")
        if p in self.creatures and self.creatures[p] not in self.team:
            out.append(f"A wild {self.creatures[p]} creature is here.")
        k = self.keepers.get(p)
        if k:
            out.append(f"Keeper {k['name']} is here" + (", beaten." if k["beaten"] else f" with a {k['kind']} creature."))
        return " ".join(out)

    def order(self, text):
        word, _, rest = text.strip().lower().partition(" ")
        if word in ("", "help"):
            return self.INTRO
        if self.steps >= self.MOST:
            return "Your steps are used up."
        self.steps += 1
        k = self.keepers.get(self.at)
        if word == "look":
            return self.scene()
        if word == "bag":
            return f"Tools: {', '.join(sorted(self.bag)) or 'none'}. Creatures: {', '.join(sorted(self.team)) or 'none'}. Keepers beaten: {self.done()} of {self.goals}. Steps used: {self.steps}."
        if word in SIDES:
            to = self.exits[self.at].get(word)
            if not to:
                return "There is no way there."
            need = self.gates.get(frozenset((self.at, to)))
            if need and need not in self.bag:
                key = (self.at, word, frozenset(self.bag))
                self.again += key in self.asked
                self.asked[key] = 1
                return f"The way {word} needs the {need}."
            self.at = to
            return self.scene()
        if word == "talk":
            if self.at not in self.people:
                return "Nobody here has anything to say."
            who, said = self.people[self.at]
            i = self.heard.get(who, 0)
            self.heard[who] = i + 1
            self.again += i >= len(said)
            return f'{who}: "{said[i % len(said)]}"'
        if word == "catch":
            kind = self.creatures.get(self.at)
            if not kind or kind in self.team:
                return "There is nothing to catch."
            self.team.add(kind)
            return f"You caught the {kind} creature."
        if word == "fight":
            if not k or k["beaten"]:
                return "There is nobody to fight."
            if rest not in self.team:
                return f"You have no {rest or 'such'} creature."
            if k["kind"] in self.beats[rest]:
                k["beaten"] = True
                self.bag.add(k["gives"])
                return f"Your {rest} beats the {k['kind']} of {k['name']}. You get the {k['gives']}."
            self.lost += 1
            self.lost_again += (rest, k["kind"]) in self.fought
            self.fought.add((rest, k["kind"]))
            self.at = self.start
            return f"Your {rest} loses to the {k['kind']} of {k['name']}. " + self.scene()
        return "Not known. Orders: look, north, south, east, west, talk, catch, fight KIND, bag."

    def done(self):
        return sum(k["beaten"] for k in self.keepers.values())

    def score(self):
        return {"task": "world", "done": self.done(), "of": self.goals, "steps": self.steps, "asked_again": self.again,
                "lost": self.lost, "lost_the_same_way_again": self.lost_again, "tools": sorted(self.bag)}

    def solve(self):
        """Done with everything known: that it can be done, and in how many steps."""
        while self.done() < self.goals:
            order, best = self.reach(self.at, self.bag, self.gates), None
            for p in order:
                k = self.keepers.get(p)
                mine = next((c for c in sorted(self.team) if k and not k["beaten"] and k["kind"] in self.beats[c]), None)
                if mine or (self.creatures.get(p) and self.creatures[p] not in self.team):
                    best = (p, f"fight {mine}" if mine else "catch")
                    break
            if not best:
                return False
            way, p = [], best[0]
            while self.parent[p]:
                way.append(next(s for s, q in self.exits[self.parent[p]].items() if q == p))
                p = self.parent[p]
            for s in way[::-1] + [best[1]]:
                self.order(s)
        return True


class Numbers:
    """Fourteen unknown rules for whole numbers. Later ones are made of earlier
    ones; some look like a simpler rule until the numbers grow."""

    MOST = 1200
    LARGEST = 500

    def __init__(self, seed):
        r = random.Random(f"numbers {seed}")
        self.name, self.rules, self.told = "numbers", [], []
        digits = lambda n, b: 0 if n == 0 else n % b + digits(n // b, b)

        def base(i):
            k = i % 5
            if k == 0:
                a, b, m = r.randrange(2, 9), r.randrange(1, 9), r.choice([23, 29, 31, 37])
                return lambda n: (a * n * n + b * n) % m
            if k == 1:
                b, c = r.choice([3, 4, 6, 7]), r.randrange(2, 6)
                return lambda n: c * digits(n, b)
            if k == 2:
                a, b, c = r.choice([(3, 7, 2), (5, 8, 1), (4, 9, 3), (7, 11, 2)])
                return lambda n: (a * n + c) // b
            if k == 3:
                p, q, c = r.choice([4, 6, 9]), r.choice([5, 7, 11]), r.randrange(3, 9)
                return lambda n: c * (n % p) + (n % q)
            a, m = r.randrange(2, 7), r.choice([41, 43, 47])
            return lambda n: pow(a, n % (m - 1), m)

        def keep(rule, told):
            """Only a rule that has something to find and is like no other."""
            row = tuple(rule(n) for n in range(200))
            new = len(set(row)) > 5 and row not in self.rows
            if new:
                self.rows.append(row)
                self.rules.append(rule)
                self.told.append(told)
            return new

        self.rows = []
        while len(self.rules) < 6:
            keep(base(len(self.rules)), "stands alone")
        while len(self.rules) < 14:
            i = len(self.rules)
            a, b = r.sample(range(i - 5, i), 2)
            f, g, u = self.rules[a], self.rules[b], r.randrange(2, 7)
            how = r.choice(["inside", "sum", "turn", "late"])
            m = r.choice([53, 59, 61, 67])
            if how == "inside":
                rule = lambda n, f=f, g=g, u=u: f(g(n) + u)
            elif how == "sum":
                rule = lambda n, f=f, g=g, u=u, m=m: (u * f(n) + g(n)) % m
            elif how == "turn":
                rule = lambda n, f=f, g=g, u=u: f(n) if n % u else g(n)
            else:
                late, step = r.randrange(35, 90), r.choice([7, 9, 13])
                rule = lambda n, f=f, g=g, u=u, late=late, step=step: f(n) + (g(n) if n >= late and n % step == 0 else 0)
            keep(rule, f"is made of F{a + 1} and F{b + 1}")
        self.asks = [[r.randrange(10**6, 10**7) for _ in range(3)] for _ in self.rules]
        self.given, self.used, self.again, self.tries = {}, 0, 0, 0
        self.known = set()
        self.INTRO = (
            f"There are fourteen rules F1 to F14; each gives a whole number for every whole number from 0 on.\n"
            f"Orders, several in one request with ; between them (at most 12): 'F3 17' or 'F3 0-9' tells values (numbers "
            f"up to {self.LARGEST}, {self.MOST} values in all); 'about F9' tells what it is made of; 'questions' lists "
            f"what is to be found: the values at three large numbers for each rule; 'answer F3 A B C' gives your three "
            f"values, once more if you change your mind, but nobody tells you whether they are right.")

    def order(self, text):
        t = text.replace(",", " ").split()
        if not t or t[0].lower() == "help":
            return self.INTRO
        if t[0].lower() == "questions":
            return "\n".join(f"F{i + 1} at {', '.join(map(str, a))}" for i, a in enumerate(self.asks))
        word = t[0].lower() if t[0].lower() in ("about", "answer") else None
        rest = t[1:] if word else t
        try:
            i = int(rest[0].upper().lstrip("F")) - 1
            rule = self.rules[i] if i >= 0 else None
        except (ValueError, IndexError):
            rule = None
        if rule is None:
            return "Not known. Write: F3 17, F3 0-9, about F9, questions, answer F3 A B C."
        if word == "about":
            return f"F{i + 1} {self.told[i]}."
        try:
            if word == "answer":
                self.given[i] = [int(x) for x in rest[1:4]]
                self.tries += 1
                return f"Noted for F{i + 1}: {self.given[i]}."
            a, _, b = rest[1].partition("-")
            ns = range(int(a), int(b or a) + 1)
        except (ValueError, IndexError):
            return "Not understood."
        if not ns or ns[-1] > self.LARGEST or len(ns) > 60:
            return f"Numbers from 0 to {self.LARGEST}, at most 60 at a time."
        if self.used + len(ns) > self.MOST:
            return f"Only {self.MOST - self.used} values are left."
        self.used += len(ns)
        self.again += sum((i, n) in self.known for n in ns)
        self.known.update((i, n) for n in ns)
        return f"F{i + 1} from {ns[0]}: " + " ".join(str(rule(n)) for n in ns)

    def score(self):
        right = [sum(x == self.rules[i](n) for x, n in zip(self.given.get(i, []), self.asks[i])) for i in range(14)]
        return {"task": "numbers", "done": sum(x == 3 for x in right), "of": 14, "values_right": sum(right),
                "values_used": self.used, "asked_again": self.again, "answers": self.tries}

    def solve(self):
        for i, a in enumerate(self.asks):
            self.order(f"answer F{i + 1} " + " ".join(str(self.rules[i](n)) for n in a))
        return self.score()["done"] == 14 and len(set(self.rows)) == 14


TASKS = {"world": World, "numbers": Numbers}


def serve(task, port):
    class Answer(BaseHTTPRequestHandler):
        def say(self, text):
            data = (text + "\n").encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            self.say(json.dumps(task.score()) if self.path == "/score" else task.INTRO)

        def do_POST(self):
            line = self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode("utf-8", "replace")
            orders = [o for o in line.replace("\n", ";").split(";") if o.strip()] or [""]
            self.say("\n".join(f"> {o.strip()}\n{task.order(o)}" for o in orders[:12]))

        def log_message(self, *_):
            pass

    HTTPServer(("127.0.0.1", port), Answer).serve_forever()


if __name__ == "__main__":
    if sys.argv[1:] == ["check"]:
        bad = 0
        for kind, made in TASKS.items():
            steps = []
            for seed in range(40):
                t = made(seed)
                ok = t.solve()
                bad += not ok or getattr(t, "goals", 8) != 8
                steps.append(getattr(t, "steps", 0))
                if not ok or getattr(t, "goals", 8) != 8:
                    print(kind, seed, "is not right", t.score())
            print(kind, "40 seeds,", "steps with all known:", min(steps), "to", max(steps))
        sys.exit(1 if bad else 0)
    serve(TASKS[sys.argv[1]](sys.argv[2]), int(sys.argv[3]) if len(sys.argv) > 3 else 8731)
