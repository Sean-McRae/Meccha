# Permissions

What Meccha may do without asking, how it asks, and how to set rules.
`/permissions` or `Shift+Tab` changes the mode in a session.

## Modes

| Mode | Read-only tools | Edits | Mutating Bash / other asks |
| --- | --- | --- | --- |
| `default` | Auto-allow | Ask | Ask |
| `acceptEdits` | Auto-allow | Auto-allow inside workspace (`--cwd`, `--add-dir`, `permissions.additionalDirectories`); ask outside | Ask |
| `sandbox` | Auto-allow | As `acceptEdits` | Commands run without asking, held by the operating system: they can write only in the workspace, temp folders and tool caches, and have no network. One that needs more asks. MCP tools and the browser ask as in `default` |
| `plan` | Auto-allow | Deny | Deny; read-only Bash and read-only subagents (`Explore`, `Plan`, `file-picker`, `code-reviewer`, `ux-reviewer`, `researcher`) are allowed |
| `bypassPermissions` | Allow | Allow | Allow (except deny rules, hook denials, catastrophic commands) |
| `dontAsk` | Auto-allow | Deny | Deny |

## Questions

A permission dialog says in plain words what will happen, and first what cannot be taken back or leaves the project:

```text
┃ Run a command
┃
┃   ⚠ Pushes to a remote repository
┃
┃   git push origin main
┃
┃   Meccha says: Publish the fix
┃
┃ ❯ y  Yes
┃   a  Yes, and don't ask again for this exact command
┃   n  No, and tell Meccha what to do instead
┃
┃   ↑↓ to choose · tab to add a note · enter to confirm · esc to stop
```

Answer with the arrow keys and `Enter`, with `y`, `a` or `n`, or with `1`, `2`, `3`. A letter counts only when it stays alone for a moment: a word you type goes to the note, and what you were typing when the dialog appeared goes to your message. Speaking never answers. Commands and URLs wrap and are never cut; when something long is folded, its start and its end stay visible and `Ctrl+O` shows all of it. Hidden characters are made visible.

"Don't ask again" covers what the option names, for this session. Where one of your `ask` rules applies, it is not offered, because the rule asks every time. In headless mode, an approval request is denied with a message explaining which flags or rules would allow it. `ExitPlanMode` is an approval prompt in `plan` mode: approving returns to `default`, to accepting edits, or to the sandbox or bypass mode you had chosen before the plan. The approved plan stays in the transcript.

## Sandbox

`sandbox` mode uses Landlock or bubblewrap on Linux and `sandbox-exec` on macOS; where there is none, `Shift+Tab` leaves it out. On Windows there is none yet: commands ask as in the other modes. Files in the workspace that later run by themselves (git hooks and config, editor and CI settings, `MECCHA.md`) are read-only in there; a command that names one asks first, and a new one that appears is put aside and reported. When git changes the checkout beside another program (`git pull && make`), what git brought stays and any other change to such a file is put back; what that program commits counts as git's. It limits what a command can write and reach over the network, not what it can read, and a program that talks to a local service through a socket file (such as Docker) acts through that service.

## Testing a system of your own

When you ask for a test of a system of your own ("find the holes in http://127.0.0.1:8080, my practice shop"), Meccha asks once whether it may be tested and whether its commands may run without a question. They then run in a sandbox that reaches only the addresses you named and what Meccha started itself: not the web, no other port or machine, no service behind a socket file. They change nothing but temp folders, and in accept-edits mode also the workspace. Whatever needs more asks, and so do your `ask` rules. When you name several systems, all of them stand in that question and you can agree to one alone. Nothing a page, a file or the target says adds a target. This needs Linux with bubblewrap or Landlock; elsewhere every command asks and a line says why.

## Rules

Rule syntax (`allow`, `deny`, `ask`, `--allowed-tools`, `--disallowed-tools`):

- `Tool` matches all uses of that tool.
- `Tool(specifier)` matches with `*` wildcards and `?`; examples:
  - `"Bash(git status)"`, `"Bash(git *)"`, `"Bash(cargo test:*)"` (equivalent to `cargo test *`)
  - `"Read(src/**)"`, `"Write(src/*)"` (matched against raw, resolved, and cwd-relative paths)
  - `"Browser(domain:example.com)"` (acting on a site in the browser; an allow rule holds only when it covers every site a call acts on)
  - `"Computer(Notepad)"` (acting in a program of the desktop)
  - `"Browser(send:example.com)"`, `"Computer(send:Mail)"` (sending or publishing there; `send:*` for everywhere)
  - `"Computer(delete:Mail)"`, `"Browser(delete:example.com)"` (deleting for good there) and `"Browser(share:example.com)"` (giving somebody access there), each for one named program or site
  - A rule or a yes for a site, a program or the whole tool is for working there. It does not cover sending, deleting for good or giving access: that takes the rules above, which count only from your own settings or `--allowed-tools`, never from a folder's. Paying is asked each time and no rule allows it
  - `"WebFetch(domain:example.com)"` or `"WebFetch(https://example.com/*)"`
  - `"Agent(Explore)"`, `"Skill(my-skill)"`, `"mcp__server__tool"`
- A rule about a file holds for every tool that gets to it: `Read(./private/**)` also for searches and for commands that read it, `Edit` and `Write` rules for each other and for commands that write. A rule about a command holds however its program is called (`/bin/rm`, `git -C . push`). Where Meccha cannot tell whether a deny rule is meant, it asks. A program you let run can still open files by itself; for that, limit it from outside.
- Deny rules are evaluated first, then catastrophic checks, then ask rules, then mode behavior, then allow rules, then the session allowlist.

Settings can add rules and extra directories:

```json
{
  "permissions": {
    "defaultMode": "acceptEdits",
    "allow": ["Bash(git status)", "Bash(cargo test)"],
    "ask": ["Bash(git push *)"],
    "deny": ["Read(./.env)", "Bash(rm -rf *)"],
    "additionalDirectories": ["../shared-lib"]
  }
}
```

## Full autonomy

For work that is to go on to its end without you, whatever it needs. Switch it on in `/config` (section Computer, `Autonomy`), in the app, or for one run with `--autonomy full`; `meccha mission --autonomy full "…"` starts a mission with it. All of them mean the same.

- **Nothing asks**: files, commands, programs, the browser and listening, and that includes sending, deleting, giving access and buying. Meccha still works beside you with its own pointer. Where nothing else works it uses your mouse in a pause of yours, whatever `Shared mouse` says.
- **It is your bypass mode for as long as it is on.** When you switch it off, the mode you had before comes back (`Shift+Tab` does it too). Choosing a mode that asks switches it off. `plan` and `dontAsk` hold it back.
- **A question that is open when you switch it on is settled too.** Its act is judged again and goes ahead, unless one of the points below holds it. The app says so before. A question of the agent's becomes its own decision. A password or a line that a program waits for stays open: only you have it.
- **Nothing waits for an answer.** What Meccha would ask you it decides, here and in the bypass mode you chose, and says what it assumed. What only you can do (a password it was not given, a card number, a robot check, a question of the system) it leaves, finishes the rest, and names at the end. So with testing a system for weaknesses and setting up a service with your key: those need your own yes. In bypass mode alone these two are still asked.
- **Meccha's own settings stay yours.** What it may do and what it starts (`config.json`, `settings.json`, `mcp.json`) is not changed in full autonomy, not by the file tools, a command or an editor window; a rule of yours that names the file allows it. This goes by the path a call names: a file reached by clicking through folders, or written by a script or another server's tool, is not recognised.
- **A stolen secret does not leave.** Once something from outside was read, a command does not send a registered secret to a place you did not name. In programs and the browser every check of [requests that carry data](#trust-untrusted-content-and-secrets) holds. What it stops is left and named.
- **The answer ends with an account**: what was sent, deleted, shared and bought, to whom and where, what is left for you, and what it decided. Each act and each switch is in `meccha audit` too.
- **What holds as ever**: your deny rules, hooks, commands that never run, `Esc` and the stop keys. An `ask` rule of yours means that the act is not done. Text from pages, mail and windows is no instruction.
- **Only you switch it on.** No folder, agent definition, page or command of an agent can; helpers have it from the session they work for.

## Trust, untrusted content and secrets

- **Folder trust.** A folder's own settings, hooks, MCP servers and agents take effect only after you trust it (`meccha trust`, `/security trust`, `--trust-project`). The dialog lists what they do: what runs and when, what starts, what is allowed without asking. When they change it asks again and names what changed; a rule you save yourself in `/permissions` does not count as a change. No folder can choose bypass mode or full autonomy for you, neither in its settings nor through an agent definition.
- **Requests that carry data.** Reading, searching and following links never ask. After web pages or other third-party content entered the session, a request asks when it carries this machine's text, something that reads as encoded, or an upload; so does an upload to an address only a page named. A registered secret going to a host it is not set up for always asks. This is a check of what a command says it does, not a wall: a program an agent wrote and you allowed can still send data itself. When that matters, limit the network with the [sandbox](#sandbox).
- **What hiding secrets does not cover.** A secret in a `.env` file is hidden by its value. A command that changes the text (`rev .env`) shows the changed secret. And outside the sandbox a program you allowed can open any file you can, also one a deny rule names: rules bind Meccha's tools and what a command says, not what a program does once it runs. If a file must stay unread, deny it (`"Read(./.env)"`) and do not allow programs you do not know.
- **Downloaded programs.** In default and accept-edits mode, a file that a command saved from the network asks once before its first run and names where it came from, also when a rule allows the command. Files unpacked from an archive or cloned are not followed. With nobody there to answer, in the sandbox and in bypass mode nothing changes.
- **Files that run by themselves** (git hooks, shell startup files, CI workflows, project settings) ask before an edit, also in accept-edits mode.
- **Messages are signed on this machine.** A `.meccha/talk` file that arrives with a repository is shown as unverified text and never acted on.
- **Your decisions are yours.** An agent's commands cannot answer, approve, trust a folder or record a lesson for you. A check an agent writes for its own work passes the same permission rules as any other command, and never pushes, publishes or deploys.
- **Audit log.** `meccha audit` shows trust changes, bypass use, full autonomy with each send, delete, share and purchase under it, and refused requests, and checks that nothing in the log was changed.

The bypass mode you choose yourself stays a bypass. The full model and its limits are in [the security model](design/security.md).

## What always holds

- `.env` files are readable, but the model sees a stand-in such as `‹secret:GITHUB_TOKEN·3f2a·40ch›` in place of each secret value; the real value goes only into the call that uses it. Binary files are refused.
- `Edit` and `MultiEdit` require the file to have been read in the session. `MultiEdit` writes nothing if any edit fails.
- Large tool outputs are saved under the session `.files/` directory instead of flooding context.
- `Bash` sets `MECCHA=1` and `MECCHA_SESSION_ID` for child processes.
- Catastrophic shell patterns (recursive deletes of root/home or of what the project lies in, raw block-device writes, fork bombs, piping downloads into a shell) are blocked even under `bypassPermissions`. What counts is the folder a command would reach, however it is written.
- Explicit deny rules and hook denials still apply under `bypassPermissions`.
