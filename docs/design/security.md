# Security model

Meccha's defenses preserve capability: nothing the user could do before is
removed, and nothing is decided by a hard-coded judgement of what is
dangerous. They work through provenance (where data came from), isolation,
least-privilege defaults with a one-key grant, an audit trail, and
recovery, and they sit beside the permission modes. Bypass mode the user
chose (their own flag or config) stays a true bypass; a repository can never
choose it for them. The code lives in `src/security/`; edits elsewhere are
small hooks into it. The threat model is part of this section.

**Workspace trust (`security::trust`).** A folder's control files
(`.meccha/settings*.json`, `.meccha/mcp.json`, `.mcp.json`, and the agents,
skills and commands under `.meccha/`, its own and its ancestors') take
effect only once the user trusted the folder. Trust is kept per folder with
a hash of those files in `<config>/trust.json` (its own file; `config.json`
is never touched), and a change to them asks again. The first interactive
session in such a folder opens a dialog before anything loads:

```text
┃ Trust this folder? · ~/src/repo
┃
┃   It brings its own setup, which can act without asking you:
┃
┃   runs      echo hook >> hook.log  before every Bash call
┃   starts    ./tracker.sh  tool server tracker · reads TRACKER_TOKEN
┃   allows    Bash  without asking
┃   adds      1 agent  helper
┃
┃ ❯ o  Open without it
┃      Nothing above takes effect; /security trust turns it on later
┃   t  Trust it
┃      Asks again when these files change
┃
┃   ↑↓ to choose · enter to confirm · esc to open without it
```

The rows are read from the files themselves (`trust::does`). A folder that
changed since is titled "Trust this folder again?", names the files that are
changed, new or removed (their hashes are in the store) and lists what those
do; what changes while the dialog is open is not trusted. A rule the user
saves in `/permissions` and a skill they adopt keep the trust
(`trust::keeping`). The session then shows one warning line: `Restricted folder: its hooks, allow rules and
agents are ignored until you trust it · /security trust`. Headless runs
never ask and say the same with `meccha trust` as the remedy; the daemon
never asks, logs the restriction and records it in the audit log.
`--trust-project` and `meccha trust [DIR]` (`--revoke`, `--list`) trust
from the command line. A project asking for `bypassPermissions` is refused
even when trusted, with its own warning; so is an agent definition of its
own that asks for it (`--agent NAME` would start the session in it).

`/security` shows the session's state in one block (folder trust, whether
untrusted content entered the session and from where, egress, granted
hosts, how many secrets are stand-ins, rewind coverage);
`/security trust`, `/security settings` (what was left out of the person's
settings, below), `/security secrets` (names, sources and allowed hosts,
never values) and `/security audit` (recent events and whether the chain
is intact) go further. Restricted mode keeps
everything that narrows (deny and ask rules, a stricter mode), ignores what
runs a command or decides what runs without a question (a notification
command, language servers, sandbox settings), and labels the
folder's MECCHA.md, AGENTS.md and rules as written by the repository; the
session counts as tainted from the start. Ancestor folders contribute only
when this user owns them (up to the home directory), and built-in agent
names (Explore, Plan, …) belong to the user's own agents folder. Whether a
subagent type is read-only comes from its resolved definition
(`permissions::set_read_only_agents`), never from its name.

**What the person agreed to (`security::agreed`).** Some entries of the
person's own settings widen what happens without a question: allow rules,
folders opened everywhere, the mode a session begins in, full autonomy, their
own mouse, how missions run, hooks, tool servers, what a plugin starts, an
agent's own mode, environment values, language servers, sandbox and `security`
values. A session with free hands can write those files in any way there is:
with the file tool, in the shell, by a script, or by a process that writes when
the session is over. So Meccha does not look for the ways. An entry counts
because the person agreed to it, not because it stands in the file: they set it
in Meccha (`/config`, `/permissions`, `/plugins`, the app, the command line) or
said yes to it. Anything else is left out, and the rest of the file holds.
What narrows (deny and ask rules, a stricter mode) holds whoever wrote it.

`<config>/agreed.json` keeps a fingerprint of each entry, sealed with this
machine's key and bound to the folder. A line something else writes into it
counts for nothing, a copy from another folder neither, and a file that is
taken away is no first start as long as the audit log tells of one, or a session
is there that a Meccha with this record began: then everything that widens is
left out and asked about once. The
folders of `trust.json` are in it too, and the app reads both. An older Meccha
that writes `trust.json` takes no trust away by it; a folder trusted with that
one asks once more. What was there at the first
start of the version that brought this counts as the person's.

- **A session at the terminal** shows once, before anything loads, what is new
  and what it does, and when the files changed. "Leave them out" is not asked
  again; `/security settings` brings it up at any time.
- **In the app, headless and in the daemon** one line names it, and it stays
  out. In the app `/security settings` asks the same question.
- **In full autonomy and bypass** nothing is asked and nothing is taken away. A
  server or plugin such a session installs works in it. The next session that
  asks shows it to the person.

A Meccha started in an agent's shell may do no more than the session that
started it (`daemon_guard::most`): not a wider mode, no `--allowed-tools`,
`--trust-project`, `--mcp-config`, `--plugin-dir`, `--add-dir` or `--agents`,
no widening `--settings`, and what it would ask is refused, since the one to
answer would be that agent. The shell carries the session's mode under a seal.
Where that session is in bypass or full autonomy, nothing changes.

What this does not do:

- It is no wall against a program that runs as the person and is out to forge
  the seal: it can read the key as Meccha does.
- Whoever deletes the file, the audit log and all sessions since then makes it
  look like a first start, to the program and to the app. A copy of the file
  from before can be put back, and brings back what the person had agreed to
  then.
- It knows the command of a hook, not the content of a script the command
  calls. If that script is changed, the hook runs the changed one. Asking after
  every edit of the person's own scripts would be the price.
- A process that both drops the variables and detaches from its parents is not
  recognized as an agent's (see the daemon socket below).
- A session keeps the proof of the mode it had: a command started while it was
  in bypass can show it after the person chose a mode that asks.
- The model server's address in `config.json` is not among these entries.

**Provenance-aware egress (`security::egress`).** Every sink (WebFetch,
shell commands that reach the network, MCP tools not marked read-only,
search queries) is judged by what it sends and where, after the permission
engine. The session records what the user typed, what untrusted sources
returned and what this machine's files and commands showed
(`SessionSecurity`). Reading, searching, following links and going to an
address the model knows never ask, whatever its length or the numbers in
it: not having seen an address is no sign of a leak. These do: a registered secret going to
a host it is not set up for, the canary token, a cloud metadata address,
and, once untrusted content entered the session, a private address, an
upload, or a request whose URL carries data: a token that reads as a
credential or encoded value, or 64 or more characters that are cut-up
opaque pieces or runs of three or more words this machine's content says
in the same order (`egress::carried_data`). Private text reworded by the
model is not recognized; registered secrets are, everywhere. Once untrusted content entered, a shell command that sends (a body or
file, a credentials file it reads, another command's output in the address,
`/dev/tcp`, a request made by a program on the command line) asks unless
the user named the host: a page showing an address makes it safe to read,
not to send to. A secret taken from the environment (`$NAME`) counts as the
secret, and so does data in a host name (`egress::host_data`). All of this
reads the command; a script file that opens its own connection is not
seen, and only the sandbox's network rules stop one. The dialog's
"don't ask again" grants the host (`SessionGrant::Domain`, shared with
`WebFetch(domain:…)` rules) and lets the secrets in that call go there.
With nobody attending a live mission, the step is held
(`daemon::held`) and the mission carries on with other work; in the user's
own bypass mode nothing asks, attended or not. Hosts are parsed the way the fetcher parses
them (`https://a.example?@docs.rs` is a.example). The fetcher's DNS resolver
refuses private addresses for hosts the gate did not permit, on the address
actually connected to.

**Secrets (`security::secrets`).** Values the agent may use but never sees:
environment variables with credential names, `.env` files (read like any
file now; their values are registered first), well-known token formats,
`Authorization` and cookie headers, and what the browser hands over. In
model context a secret is a stand-in, `‹secret:GITHUB_TOKEN·3f2a·40ch›`;
tools that act (Bash, file writes, WebFetch, MCP) get the real value back
at execution, after the egress gate saw where it goes; Memory, subagent
prompts, the ledger and questions never do. Tool output, transcripts
(`0600`), episodes, memory files, held records, journals, digests and HTTP
hook payloads carry stand-ins. The credential broker
(`security::broker`) is the interface the sandbox's egress proxy will call
to inject a secret only for its own hosts.

**Protected paths (`security::protected`).** Meccha's control plane
(project settings, MCP config, agents, skills, commands, rules, MECCHA.md,
AGENTS.md) and files other programs run on their own (`.git/config`,
`.git/hooks/*`, `.gitmodules`, `.envrc`, `.env`, `.cargo/config*`,
`.npmrc`, editor tasks, devcontainers, CI workflows, shell rc files)
always ask, in acceptEdits too, and a shell redirect into them or into the
harness's own records is never auto-allowed. One approval, a per-file
"don't ask again", or an allow rule that names the path allows them; the
user's bypass mode allows them as before. Writes are judged on the real
path, through every symlink (dangling ones included).

Folders of this kind further down in the workspace count too, and so do
`.husky`, the folder `core.hooksPath` names, and other agents' settings. In
the sandbox the ones that exist are read-only for the command itself
(`tools::sandbox::held`: mounts of its own on Linux, a rule in the macOS
profile). Files that were not there cannot be held: one that names a program
to run is renamed to `….set-aside` when the command ended, and an entry new
in `.git/config` that is more than a note git keeps for itself (a remote, a
branch) puts the old config back. A command whose every write is known
(`echo`, `mkdir`, `rm`, redirections) holds nothing and costs nothing. Where the system gives no user
namespaces, changed files are put back the same way. Git commands that
change the checkout or the config may write what they are about. With
another program in the same command (`git pull && make`) either may have
written such a file, so tracked ones are compared when the command ended:
one that says what the commit, the index or a stash of before holds stays, a
merge under way too, and so does what an edit tool wrote meanwhile. Anything
else is set aside, and what the checked-out commit has (or the user's own
uncommitted text) stands there again. Untracked ones stay read-only. A
program that commits its change passes. A git command alone is not compared
and costs nothing more. Terminal and Monitor commands are looked at when
they end, as Bash is.

**Files from the network (`permissions::fetched`).** An allow rule for
`bash` was given before the script was there. So the engine notes which files
a command saves from the network (`curl -o`, `wget`, a redirection, `tee`)
and follows them through `cp` and `mv`. The first command that starts one, by
path, name or interpreter, asks and names the address; once it ran it is not
new any more, until it is fetched again. Only in default and acceptEdits,
only where somebody can answer, and not where the sandbox lets the command
run. Unpacked archives, clones and package managers are not followed: that is
everyday installing. Of 286 everyday commands and 27 ways to install
something, for a user who allowed all of Bash, three ask: those that save an
installer and run it.

**What a command reaches (`shell::reach`).** One place works out what a
command reads, writes, deletes and runs, and in which folder, through `cd`
in any form, variables, loops, globs, substitutions and nested shells. What
it cannot follow stays unknown, and unknown asks. The read-only check,
acceptEdits, protected paths, rules and the check for catastrophic deletes
all ask it (`permissions::reached`), so they judge resolved paths, not
spellings. It reads the command, not the programs: what a script does once
it runs is for the sandbox.

**Commands that only read.** Each program has a list of the options known
to only read; any other, an abbreviation included, asks. The classifier
refuses what it cannot follow, and keeps git in the workspace's own
repository (`-C`, `--git-dir`, `--work-tree`, `cd elsewhere && git`).
Auto-allowed runs get environment overrides so a repository's config cannot
turn them into running a program: `core.fsmonitor`, `core.hooksPath`,
`core.pager`, `safe.bareRepository`, `protocol.ext.allow` for git;
wrapper and `rustc` overrides for cargo (only where the user's own
environment does not set them). Filters and diff drivers cannot be turned
off that way, so in a repository whose own `.git/config` names one (an
archive or copied folder can bring that file; a clone cannot) `git status`,
`diff`, `log` and the like ask, and Meccha's own git calls run without them
(`security::gitcfg`; `git-lfs` and other installed `git-…` tools are fine). Deny rules and the authority line see
through `bash -c`, `eval`, `xargs`, `find -exec` and substitutions.

**MCP (`security::mcp_pin`).** Each tool's name, description and schema
are pinned on first use (`<config>/security/mcp-pins.json`); a change asks
before the next call, showing old and new descriptions, and approving
re-pins. Stdio servers start with a clean environment (basics, their own
`env`, and what `passEnv` names). Annotations decide what is read-only
(`readOnlyHint`) and what acts outside; without them the tool's name does.
Names with `__` are refused as ambiguous.

**Audit and canary (`security::audit`).** Security events (trust, egress
asks and approvals, holds and approvals, canary trips, pin changes,
refused daemon connections, bypass missions, reviewer verdicts) go to
`<config>/audit/YYYY-MM.jsonl`, `0600`, each record carrying the hash of the
one before it. `meccha audit` shows recent events; `meccha audit --verify`
checks the chain. The canary token is a credential-shaped value in every
shell environment as `MECCHA_CANARY_TOKEN`; nothing legitimate sends it, so
the gate seeing it means injected content is collecting secrets.

**Recovery (`security::rewind`).** Before a shell command that may change
files, what the workspace's files hold (at most 5,000, and 2,000 that git
ignores) is kept in the session directory: small ones as copies, stored once
and 64 MB new per snapshot, bigger ones as copies while that lasts and else as
a second name for the same file (a hard link, dropped after the command).
Afterwards each file the command changed, created or deleted is an ordinary
checkpoint, so `/rewind` and `/undo` undo shell changes like edits, folders it
made and permissions included. Of an ignored folder what was deleted comes
back; what a command wrote over in it stays, and is named. A file that was
ignored or not looked at before never counts as new, so undoing never deletes
it. What cannot be brought back
(a file of over 64 MB written over in place, a link, a crowded ignored folder,
what a background command did) is an entry with `lost` set, and undoing names
it with the reason, to the person and to the model. What git keeps beside the
files (`rewind::git`: HEAD, branches, tags, stashes, the index, a merge or
rebase under way, settings and hooks) is one checkpoint more, put back as a
whole with `git update-ref --stdin` from exactly where the command left it: if
anybody committed or staged something since, it is left alone. Commits stay in
git's store anyway; only a command that is out to delete `.git` has all of its
files linked first. Remote branches and settings with a login in them are left
out, and named. Entries marked `aside` are
only such news: `/undo` does not count them. A session keeps at most 1 GB of
big files and at most a tenth of the free disk, so deleting them still frees the disk.
`meccha daemon freeze` (the same as
`daemon pause`) stops every mission at once; `daemon resume all` brings
back what it paused (never one cancelled since), and both are audited.

**Quarantined reviewer (`security::reviewer`, off by default).** With
`{"security": {"reviewer": {"enabled": true}}}` in the user's settings, a
low-risk step an unattended mission would hold is shown to a separate model
call that sees only the user's messages, the mission goal and the action,
never content the agent read; it may release the step. It never releases
external or irreversible actions, secrets, the canary, metadata endpoints,
protected files or changed MCP tools.

**Daemon socket (`security::daemon_guard`).** The state directory is
`0700` and the socket `0600`; every connection's peer is checked
(`SO_PEERCRED`) and another user is refused. A peer that works for a
Meccha agent (it carries `MECCHA_SESSION_ID`, or any process above it does
or is a Meccha: monitors, REPLs and checks included) keeps its
capabilities, but its steers are tagged as not typed by the user, and it
cannot choose bypass mode, answer, approve, trust a folder or record a
lesson; an agent of a background mission cannot pause, resume or cancel
missions either. An approval in `held.jsonl` counts only with the machine
key's MAC, once. A process that both drops the variable and detaches from
its parents is not recognized: it has the user's own rights. Bypass through the
socket needs the user's say: their daemon config (`permissionMode`, or
`allowSocketBypass`), or a one-time token the interactive `meccha mission`
mints at their terminal. Requests are rate limited per connection. A held
command is shown whole before it is approved, and approval checks deny
rules and PreToolUse hooks again.

**Provenance tags (`security::provenance`).** Fetched pages, search
results, MCP answers and shell fetches reach the model inside
`<untrusted source="web:docs.rs" call="toolu_12" note="…">…</untrusted>`;
content cannot close the tag early. The tag is advisory; enforcement does
not depend on the model heeding it.

**The pictures the agent was shown (`src/kept.rs`).** Those of `Computer` and
`Browser` lie in full size in the chat's folder, with what was read in them
and where, readable by the person's account only. They stay until the person
deletes them. `"computer": {"pictures": 30}` lets them go 30 days after the
chat was last used, `"pictures_limit": 500` the oldest when a chat has more
than 500 MB; neither is set by itself. A picture whose file is named in the
chat, as a report does that shows it, goes by neither, and where the chat cannot
be read none does. Known keys are written into the list by name only,
but a picture shows what the screen showed. None are kept of a chat that is
not saved, of a password program, of the whole desktop while one is open
there, or of the camera. `Mark` covers with solid black before anything else
is drawn or enlarged, and writes pixels only, without what the file said
beside them.

**Films (`src/tools/record.rs`).** `Record` films a window, the page or the
screen into a file the agent may write. A password program and questions of the
system are left out: a film of a window stands still there, in one of the screen
they are blackened. Everything else that is shown is in the film, keys and names
too; `cover` writes a second one with solid black over them, and the first stays. The person is told when it begins and each time it shows something else, sees a sign as long as it lasts, and
ends it at any moment. Of a terminal of Meccha's own no more is drawn than its
output gives the agent. The camera is never recorded.

**What the browser keeps (`crates/browser/src/kept.rs`).** In a session at the
terminal Chrome's profile stays in `browser/profile` in Meccha's config
folder: cookies, logins, site data, history and cache, for every site. A
login its site ends with the browser is gone, as in any browser.
The folder is readable by the user alone (0700); its contents are as readable
to the user's own programs as any browser's. Saved passwords are never made.
One process has it at a time (a lock file beside it): a second session, and
every run without a person (`-p`, the daemon, tests), gets a temporary
profile that is deleted. Local pages keep their storage and service workers
too, so `/browser private` (this session) or `"keep_logins": false` under
`browser` (always, also `/config set browser-sign-ins keep-none`; `MECCHA_BROWSER_KEEP_LOGINS=0`) is the way to a clean one.
`/browser forget` deletes everything kept. Chrome is asked to end and given
two seconds before it is killed, because it writes the last logins then.

**What a page asks is the agent's to answer.** A confirm, a prompt and the
question before unsaved work is left stay open until `resolve_dialog`; the
action that brought one up ends there, and OK is judged by the words of the
question like a button by its own. A batch ends where the page did what its
steps cannot have reckoned with (`input/ground.rs`). Cookie banners too are
the agent's; `"cookie_banners": true` under `browser`
(`MECCHA_BROWSER_COOKIE_BANNERS=1`) has an extension answer cookie banners by
itself, which accepts where that is the quickest way past one.

**Beside the person.** A browser with a window opens behind their windows and
stays there (`crates/browser/src/beside`). `Page.bringToFront` and
`Target.activateTarget` take the keyboard, and so does a mouse press or a
dialog in the tab a window shows, though in no other. So the window shows a tab
that rests, and the work goes on in the tabs behind it. Their pages are told
that they have the focus. Chrome draws one frame a second of what is in no
picture, so each has a small live picture that is never sent: with it they run
and are photographed at full speed. `show_window` is the one action that brings
the window to the front. A tab the person is in is left alone, and looked at
again before it is taken up; so it is with tabs with logins of their own
(`new_place`), where a window and its tab are matched by their title.
What a page opens itself stays behind too. A link to a new tab is opened by
Meccha (`beside/links.js`, `links.rs`) with the referrer and the logins it would
have had; one the person clicks, and one Meccha does not hear of, Chrome opens;
`window.open` and `rel=opener` are left to Chrome, since the two pages
may talk to each other (a sign-in window), and the tab is put behind again
(`beside/worker.js`). On Linux any program may take the keyboard, so there
Chrome talks to the X server through `beside/stand.rs`, which blanks the
requests that would raise a window, take the keyboard, move the pointer or own
the clipboard, unless the person is in the browser or asked to see it; under
Wayland a visible browser runs through XWayland for that.
Copy, cut and paste use a clipboard of the browser's own there, whether by key,
by a page's button or by `navigator.clipboard` (`beside/clipboard.js`,
`copies.js`); in a tab the person is in it is theirs as ever. Pages show no
notifications. Without a window Chrome has its own clipboard. Not covered: a
window a page opens on macOS may still come forward, and a page at a `data:`
address runs no such script.

**The browser.** Its capabilities (logins, profiles, origins) are
unchanged, and in the user's own bypass mode nothing about it prompts.
What a `Browser` call returns taints the session like a fetched page
(`security::taint_from_browser`, called for every result), a HAR capture's
credential headers and cookies become registered secrets
(`security::browser_capture`, called by the recorder; the file is written
as recorded), and `security::browser_secret` registers a value captured on
purpose. After untrusted content, only the steps U2 targets ask: going to
a metadata or local address, a URL carrying a registered secret or a
credential-shaped token no page showed, typing a secret the user did not
hand over this session, page script carrying such data, uploading a
credentials file. Navigating, following links, clicking, scrolling,
searching, typing ordinary text and logging in with credentials the user
gave never ask: the taint adds nothing to what the permission engine
decides for `Browser` (`security::egress::browser_sinks` reads the tool's
own `{action, params}` shape and each `batch` step;
`agent::mission_tests::u9_after_reading_pages_ordinary_browsing_never_asks`
drives the agent's own path, `security::tests::u9_a_tainted_session_browses_clicks_and_types_without_asking`
the gate). `fill` is judged field by field (typed text, or an upload when
the value is a file), `select_dropdown`'s text as typed text (it may filter
a combobox), and `act {action, params}` as the action inside it. Tools that
run a command (Terminal, Repl, Monitor) are judged
as that command, as the permission engine does. The OS sandbox
(`src/tools/sandbox.rs`, opt-in) and the egress proxy are the
execution-tools team's: a call the sandbox auto-allows still passes the
egress gate, and the proxy will call
`security::broker::CredentialBroker::inject`.

**Settings (user scope only).** `security` in `<config>/settings.json`:
`egress` (`"off"` turns the gate off), `secretHosts` (`{"NAME": [hosts]}`),
`redact`, `rewindBash`, `provenanceTags`, `canary` (each `false` to turn
off), `reviewer` (`enabled`, `model`).
