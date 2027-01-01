# Browser

The engine (`crates/browser/src`) is every endpoint and action, over CDP, with
trusted input. The **pilot**
(`src/pilot`) sits between the `Browser` tool and that engine and
makes one call worth more to an agent. It adds no way to act: every action
still runs through `/act`, so ownership, history, stealth timing, taint and
the egress gate see what they always saw.

**The page as an agent reads it** (`page.rs`). `state` lists one control per
line, `[12] button "Save" disabled`, `[31] textbox "Email" = "a@b.c" invalid`,
and text between them; table rows are one line; what lies behind a modal is
listed apart. Disabled controls are listed (the engine left them out), and so
is one-character text (a score, a quantity). `state {raw: 1}` and
`state {lite: 1}` give the engine's own replies.

**An action answers with its effect** (`watch.rs`, `mod.rs`). A watch opened
before the action follows navigation, requests, dialogs, downloads, script
errors and new tabs. After it, the page is captured once it has come to rest:
120 ms without a DOM change or running animation, while requests the action
started are answered (at most 4 s; a document load 10 s; a page that never
rests 0.9 s). The reply is the difference between the last view the agent was
shown and this one, or the whole page when the document is new. When nothing
differs it says so. Failed requests come with their status and the start of
their body, because that is often the only explanation there is.
`look: false` leaves the page out.

**Which element** (`aim.rs`, `find.js`). `target` takes a description
wherever an index goes: the name, optionally with its role, or with a word
from its row (`Delete Invoice 47`). An exact name beats a prefix, which beats
a part; two equal matches are never guessed between, they are listed. What is
not in the last view is looked for in the whole live document, open shadow
roots and same-origin frames included. An index stands for its element beside
the texts it was shown with. Where the page has rendered it anew, or put the
same element to use for another row, the one with that role and name beside
those texts is taken, and the reply says so; if none stands with them, nothing
is done.

**Who gets it** (`permissions/acts/whom.rs`, `press.js`). The recipients are
compared as a set, whole: names and addresses, apart at commas, semicolons and
line ends, from To, Cc and Bcc alike, also from a field that is not shown and
from the pieces a page makes of them (chips, with the address in their
attributes). An address counts before the name. At the press they must be
those that were allowed, or fewer of them; one more, another address behind the
same name, or "Anna" where "Annabel" was is a new question. A yes for the
session is compared the same way; a `send:` rule is for a site or a program,
and covers whomever is written to there. Where nobody can be read, the title of
the page or window stands for them, with its numbers except counts in brackets.
Not seen: a field of type `hidden`, ticked names in a list, a site's own number
behind a name without an address, those behind "+2", and recipients a page
shows with no field beside them.

**What a question says of a press** (`@page`, written by Meccha alone):
`names` what each thing the call points at is called, `of` what it stands with
where others are called the same ("Request 39"), `acts` what the call does that
is asked about, `steps` which step of a batch does it (`at`, from 0, `key` as in
`names`, `acts`), and `sends` what goes where, to whom, and `what`: the text as
it is written there, whole. Only beyond 100,000 characters is it cut, and then
`cut` says so. Not in it: what is written in another frame than the button's,
pictures and attached files. A yes that comes later is for the same words, the
same row and the same recipients.

**Another row under the pointer** (`who.js`, `heard.js`). Chrome presses a
place, and a row pushed in above puts another "Accept" there. What is meant is
therefore marked when the action begins: its kind, its words, and what it
stands with (the texts of its row, card or group; the largest box around it
that holds no other like it). A listener in an isolated world, set up in every
document before the page's own scripts, compares that at the event itself. If
another thing lies there, `pointerdown`, `mousedown`, `mouseup` and `click` are
stopped before the page gets them, and the answer is "the page moved, nothing
was pressed: "Accept" (Request 40) is there now, not "Accept" (Request 39)". The
same for every letter of `input` and `fill`: one that would go to another field
goes nowhere, also where the page moved between the key and its letter. One that
is drawn anew before the press is followed in the page itself, where exactly one
has the same kind, words and texts beside it. Between finding a thing and acting
on it lie a good dozen questions to Chrome, and on a busy machine a page may have
drawn itself anew by each answer, and have thrown away what the last one spoke
of. So what goes along is what the thing is, not its node (`live` in `aim.rs`,
`mark`, `here`): finding is one step in the page, and so is what acts, which
looks it up by that, compares it, brings it into view and writes, all between
two drawings. How long the answers take no longer matters. A click is the
mouse's: its place is found in one step, press and release are sent together
where the page draws itself anew, and the listener compares at the event. Where
two would fit, nothing is done. `answers_that_come_after_the_next_drawing_lose_nothing`
makes every answer late on purpose. The keyboard may move on where the
typing itself led it: from a box that is full, into an editor a key opened. Where
the call named the element, it is looked for again for 2.5 s, since nothing was
done, and a text that was interrupted goes into a plain field in one turn of the
page (`put`), so that a page that never rests has no moment to come between; a
place is the agent's to look at again. Texts that change several times within a third of a
second (a clock) do not count. Looking costs well under a millisecond in the
page and three short questions to Chrome per press.

What stays open: a page that was open before Meccha came to it, or that has
called `document.open`, may have listeners of its own that hear a press first
(the answer says so for the first). For taps `touchstart` is only listened to
while one is made, so a page's own window listener for it comes first there;
the mouse events that follow are stopped all the same. In a frame of another
site the listener is there too; a frame that slides in between the look and the
press gets it unseen, and so does one in a page that turns or scales its
frames. Two rows with exactly the same texts are the same to it. Between an
agent's screenshot and its call by coordinates nothing is compared: what lies
there when the call begins counts. Where a dragged thing is let go is looked at
right before, not at the event, unless it is let go where it was pressed. Dates, colours, sliders, native lists and files
are set by script, a millisecond or so after the last look. `send_keys` and the
raw key actions go to whatever has the keyboard.

**Whether a click lands** (`ready.js`). Before a click: scrolled into view,
the same box over two frames, enabled, and hit at one of several points, for
up to 2 s. Covered, disabled or gone is an error with the facts (what covers
it, and the buttons that has); nothing was clicked. The engine used to click
through a cover by script, which no person can do and which reported success;
`click {force: true}` still does it.

**Files a page asks for** (`chooser.rs`). An upload button opens the system's
file dialog, where no agent can go. While a call acts, Chrome hands over the
file field behind the dialog instead of opening it
(`Page.setInterceptFileChooserDialog`), also one that was never put into the
page or lies in a frame. The reply says the page asks for a file, and
`upload_file {path}` without a target fills that field. Between calls the
dialogs open as ever: the person may be clicking.

**What is the person's.** Signing in, codes, robot checks and payments: the
page stays open, they are asked, and the work goes on from there. A robot
check or a site that turns programs away is never got round; the guide and
the contract say so and name the other ways.

**The hands hold when the person writes** (`crates/browser/src/input/hands.rs`,
`drag.rs`). What goes on in the browser ends where it is, and the agent, who
reads the new words next, decides how it goes on. A list of steps ends between
two of them ("Held: the person wrote. Steps 1 to 3 done, 4 to 9 not begun."), a
text between two characters, a form between two fields and unsent, a wait and
what is played at once. Keys held down are let go. A drag stands still with the
button down; the answer says what is held and where, and the agent says
`{"action": "drag", "do": "go on"}`, `"put back"` or `"drop"`; until then no
other act of this agent is done. None of it is an error. With less than 150 ms
to go a drag runs to its end, and the answer says so. A drag nobody decides on
is put back after 30 s, and at once when the person stops the agent or the
session ends. Putting back breaks off a drag of the browser's own (the page
hears `dragend` with no effect), or carries the thing back to where it was
taken and lets go there, with the click that this would be kept from the page;
the answer says whether the page looks as it did before. A tap, a swipe and a
script of the agent's that already runs are not cut short.
A `wait` by itself also ends when an agent this one works with has written or
is done; in a list, and for all else, only the person's words count. A drag
that stands stays its agent's: the end of the call does not let go of it, no
other agent gets the mouse of that page, and each may have one standing, in a
page of its own. Whoever is stopped or leaves lets go of the keys at once, and
its drag is put back, not dropped where it is.

**What happened meanwhile** (`crates/browser/src/sight`). An answer says how
the page is; what happened in all tabs since the last one stands before it:
"Since the last answer:", then one line per thing, `- this tab: …` or `- tab
3F2A "Inbox": …`. Tabs that open, close, crash, go elsewhere or change their
title, dialogs and what was answered, downloads, sound, texts that came and went
before anybody looked, notifications and what they say, and what a page asks
for (camera, microphone, place, clipboard, notifications), which stays refused
until the person says yes. What only goes on is told once and again when it
ends, the same several times as one with its number, and when nothing happened
nothing is said. It is one record per browser; each agent has its own place in
it, `events` lists all of it, and it stands in memory alone. Chrome tells of
tabs, dialogs, downloads and sound; the rest is heard by a script in a world the
page cannot see (`sees.js`) and by one in the page's own (`asks.js`), which wraps
what a page asks for and which a page can find by looking at those functions.
The record never acts and asks no page anything when an answer is due. What
stands in quotes are a page's words, marked as such like its text. Not heard:
script errors of other tabs until their console was asked for, and
notifications of service workers. A player a script has silenced may count as
sound. There is no way yet to pass the person's yes on to what a page asked.

**Nothing is left out in silence** (`src/pilot/page.rs`, `aim.rs`). A list that
is shortened says how many are missing and the call that gives them: `… 212
more lines (state{from:188} shows them)`. What could not be looked into, a frame
that does not answer say, is named with the reason, also where something was not
found. `shot {full}` takes the whole page, smaller where it is long, and a part
of it in full size with `clip`; a picture too large to show is shown smaller,
with the way to its parts. Whatever only looks takes `tab_id` and shows another
tab, judged by the site that is open there; the agent stays in its own.

**Secrets** (`crates/browser/src/input/secret.rs`, `hide.rs`). A field is
secret when the page says so, by its type or its `autocomplete` purpose. What
is typed into one is dots of a fixed length in the reply, the history and
everything a person sees. The approval box comes before the page is asked, so
the field is looked up in the last view, then asked for; what cannot be told
stays readable, because the user has to judge what they approve.

**Approvals.** `tools::browser::placed` adds to a call what Meccha itself
knows (the sites it acts on), always replacing what the caller wrote there.
Looking and moving the view are read-only. The lasting answer is for the
sites of the call; a call on no site is remembered as exactly that call. The
box and the transcript name an element as the page names it, not as the model
does.

**Helpers** (`tools::browser::aside`). Subagents that only look share one
browser apart from the person's, signed in nowhere, opened for the first of
them and closed two minutes after the last. Each has its own place in it (a
browser context, with the usual extensions; a Chrome too old for that gives
its own place to the first helper): none sees the cookies or tabs of another.
A further browser opens only with 700 MB of memory left (`room_for_another`).
Without, the call waits half a minute for one to close, then says so and that
WebFetch works meanwhile; called again, it waits on.

**Local files** (`crates/browser/src/net/files.rs`). `file://` opens what the
agent may read without asking, in the working folder and the scratch folder.
Every request of every page is judged before Chrome reads the file, by its
real path, so a link, a frame, a redirect or a symlink leads no further.

**A browser that is gone.** A closed window or a crash is noticed by the next
call, which opens a new browser and says why. A call meant for the old page
is not run on the empty one. `/clear` and `/resume` hand the browser on to
the session that follows.

**Several things at once** (`steps.rs`). `fill` sets any kind of field by
name and may submit. `batch` runs anything the tool can do and settles between
steps that touch the page; gestures made only of raw input keep running back
to back in the daemon. Both stop at the first failure and say what was not
reached.

**The cursor** (`crates/browser/src/cursor.rs`). A visible window shows where
the agent points: a dart in the brand's bright teal that glides to its target
before the action (120 to 220 ms, at most 80 ms inside a `batch` or `fill`), with a ring on a press, amber
while something is held, and a key or a bar beside it for typing and
scrolling. Chrome's inspector overlay draws it, from a CDP session of its own,
so nothing of it is in the page: no element, event, layout or paint entry, and
input goes through it. It is taken away for every picture the agent gets, and
stays in the live screencast a person watches. Input is never kept waiting for
a picture of the cursor; a `fast` batch runs without it, and without a window
there is none. With less than full motion it does not glide or pulse: it is
where the agent is, and no action waits for it.

**The start screen** (`crates/browser/src/pages/start.rs`). A tab the engine
opens shows the fox and the name until its first page, light or dark as the
system is, with one short entrance (none with reduced motion). The tab stays
`about:blank` and the screen is a style sheet on it, all inlined: nothing in
the history, a HAR or on the network, no element or text in the page, and gone
as soon as anything is written into the body. The agent is told of an empty
tab: its pictures are taken without the screen and its title is left out.
Tabs a site opens are left alone.

**Help.** The tool definition names every action and endpoint and shows the
three calls most tasks need. `help` is one page (`control/guide.md`); `help
{about}` explains one name with the traps the contract records for it, and
`help {about: "all"}` is the whole contract (`control/browse.md`).

Decisions worth keeping:

- The effect is measured, not inferred from the action: the same comparison
  serves a click, a key, a wait and a drag.
- Pictures agree with the mouse: a full shot is in viewport CSS pixels at any
  device pixel ratio, and a zoomed region (drawn larger by Chrome, not
  enlarged afterwards) states how its pixels map back.
- `Runtime.enable` can be detected by a page, so it is sent to a second tab
  only when `console` is asked there; Chrome then replays what was logged.
- `tests/browser_tasks.rs` drives the tool through 30 tuning and 15 held-out
  local tasks and judges them by what the page reports to its server. The
  held-out set prints totals only.

## What goes on by itself

- A page's text does not say that something moves in it. So at the first look
  at a document that has a canvas or a video, or that does not come to rest, a
  few pictures over a quarter of a second are looked at (`goes.rs`, by the
  desktop's `moves.rs`), and the answer says what moves and gives one call that
  is ready to send. Where the page draws and takes keys that call is an order;
  at rest it is a press of a key the page speaks of; else it shows more
  pictures. It costs that time once a document. The order is a first try made
  out of colors and places, and no plan.
- `play` with `code` is an order, and it is Computer's own player
  (`tools.md`): `order.rs` makes one tab a desk with one window, whose pictures
  are the live ones the page draws and whose keys and mouse are the browser's
  trusted ones. So words, reports and what ends an order are the same in both.
  `play` with steps, or with only `seconds`, films as before.
- An order has a session of its own with the page, so that a picture taken
  meanwhile does not get between it and what it sees. Its keys go out in a row
  and no answer is waited for.
- It presses no control and writes nowhere. The controls are read before it
  begins and before each click, and what has the keyboard is asked right before
  each key that writes or presses. A part of the page from another site cannot
  be read, so a click there ends the order; keys do go there, unread.
- **Several agents in one page.** Each has a player and a live picture of its
  own, and a pointer in a layer and a color of its own. A page has one keyboard,
  one mouse and one focus, and Chrome names no device with an event: it lets go
  of a key when the first of two does, and takes any click for the end of a
  drag. So `input/together.rs` writes down for each tab who holds what, and all
  input goes by it. A key is up when its last holder lets go. While one holds
  the button nobody else moves the mouse; while one writes nobody else presses.
  Who is in the way is waited for half a second and then named. Whoever ends,
  is stopped or leaves lets go of its own only. Two who write or hover at the
  same time need a tab each. The overlay writes no text, so a pointer has no
  name, and as an order must not see it, none is drawn while one runs.
- It ends when the page goes elsewhere, a dialog opens, the agent acts in that
  tab in another way, the turn is broken off, or nobody looks at it for
  `seconds` (30). Looking, and a script, which needs neither keys nor mouse,
  let it go on. That it ended is said with the next answer.
- Places are pixels of the page, or of the page shown at 1568 pixels at most
  where it is larger; then the answer says so.
