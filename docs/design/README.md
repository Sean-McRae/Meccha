# How Meccha is built

These pages are the contract for how Meccha looks and behaves, and why. When
the code and a page disagree, fix one of them. They are for people who work on
Meccha; to use it, begin with the [documentation](../README.md).

<img src="../../assets/architecture.svg" alt="A terminal, a script or the desktop app leads the agent loop, which uses tools, project context and a model server" width="100%" />

| Page | What it settles |
| --- | --- |
| [The look](look.md) | One page that every screen follows: the fox, the line, the trail, colour and motion |
| [The terminal: principles and form](terminal.md) | What every part of the terminal shares: colours, motion, glyphs, keys and words. |
| [The transcript and the line](transcript.md) | How finished work reads, and what is alive above the prompt. |
| [Welcome and composer](composer.md) | The first screen, the prompt, prompt polish and voice in it. |
| [Command output and dialogs](output.md) | What commands print, how questions are asked, and what a shell gets. |
| [Agents on screen and their scheduling](agents.md) | The panel, the session view, the viewer, and who may use the model when. |
| [Memory](memory.md) | What is remembered, where, and how it is checked. |
| [Speed](speed.md) | Where the time goes and what keeps it short. |
| [Research](research.md) | Looking first, refusals of sites, playbooks, field notes. |
| [Missions](missions.md) | Work that goes on for days: evidence, fresh starts, questions nobody answers. |
| [Supervision](supervision.md) | How a person is told that something needs them. |
| [Daemon](daemon.md) | Missions without a terminal. |
| [Organization and discovery](organization.md) | Many agents on one big mission. |
| [Talk](talk.md) | Messages between agents and with people. |
| [Code intelligence](code.md) | Language servers, checks after an edit, patches, debugging. |
| [Voice and ears](voice.md) | Speech on this machine, and listening to a program. |
| [Watching along](watching.md) | A camera, a window, a film or a stream, seen as it happens. |
| [Security model](security.md) | The threat model, what is enforced, and what is not. |
| [Model adaptivity](models.md) | How Meccha fits itself to the model it runs on. |
| [Autonomy](autonomy.md) | Attempts, audits, rubrics and `meccha bench`. |
| [Execution tools](tools.md) | Terminal, monitor, script, documents, worktrees, the desktop, the sandbox, time. |
| [Browser](browser.md) | The engine, what an agent sees of a page, and what is asked. |

The desktop app has its own: [how it looks](../../desktop/DESIGN.md) and
[how it is put together](../../desktop/ARCHITECTURE.md). Programs that lead
Meccha over a pipe use the [live protocol](../LIVE.md).
