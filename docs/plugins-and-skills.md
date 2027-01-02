# Plugins and skills

A skill is a way of working written down once. A plugin brings skills, tool
servers, agents, commands and hooks in one piece.

## Plugins

Plugins add what Meccha does not ship: ways of working, tool servers for programs such as Blender or a game engine, agents, language servers, local models. Plugins and marketplaces in the common plugin format work as they are.

You need not know what exists. When a task would come out clearly better with something you do not have, the model looks for it with its `Plugins` tool and asks before it installs. Or do it yourself, in a session with `/plugins` or outside one:

```bash
meccha plugin search video          # what there is, by what you want to do
meccha plugin add mcp-for-blender   # by name
meccha plugin add owner/name        # any repository with skills or a plugin
meccha plugin market add owner/name # look in one more marketplace
meccha plugin update                # newer versions
meccha plugin off NAME              # keep it without using it
meccha plugin remove NAME
meccha plugin set NAME KEY VALUE    # a setting the plugin asks for
```

- **Meccha's own marketplace** is [`.meccha-plugin/marketplace.json`](../.meccha-plugin/marketplace.json) in this repository. Most entries are somebody else's work, listed at the exact commit that was looked at; where one needs a big download, a strong machine or has a license with limits, its description says so. The rest are Meccha's own, in [`plugins/`](../plugins): speech, music, timing, 3D from a photo, ComfyUI, game engines, pixel art, surfaces and landscapes. The list and Meccha's own plugins ship inside the program; `meccha plugin update` fetches the newest.
- **Nothing a plugin brings runs while it is installed.** If it will start programs by itself later (tool servers, language servers, hooks), you see each command first and decide. An update that wants to start something new asks again.
- **Commands inside a skill** (`` !`command` ``) run when the skill is opened, never before, and under the same rules and questions as any other command. One that was refused or failed is named in the text.
- **Big plugins** take one line of the prompt each once the lists would grow long; the model opens one by its name to see its skills, commands and agents.
- **It is somebody else's code.** Once installed it works with your rights, in every folder. A project folder cannot install one or switch one on.
- **Names.** Where a plugin's skill, agent or command has the name of one you already have, yours stays and the plugin's is `plugin:name`. Its agents run on your model, whatever model they name.
- **Where it is kept:** `plugins/` in Meccha's configuration folder.

What works when:

- What you install in a running session is there at once: skills, tool servers, commands, agents and programs for the shell. Helpers that already work hear of it too. Only hooks and language servers wait for the next start.
- Plugins that come as an npm package or an archive are not fetched yet. Output styles, workflows, themes, channels and monitors of a plugin are not used, nor hooks that are a prompt or an agent, or for events Meccha does not have. What is left out is named when you install.

### Names a plugin can use

In its hooks, tool servers and skills a plugin may write these; Meccha puts the value in, and sets them for the programs it starts:

| Name | Value |
| --- | --- |
| `${MECCHA_PLUGIN_ROOT}` | The folder the plugin is installed in |
| `${MECCHA_PLUGIN_DATA}` | A folder that stays when the plugin is updated |
| `${MECCHA_PROJECT_DIR}` | The folder Meccha works in |
| `MECCHA_PLUGIN_OPTION_<KEY>` | A setting the plugin asked for, for its hooks |

## Skills

A skill is a directory containing `SKILL.md`:

```markdown
---
name: release-check
description: Pre-release verification checklist.
allowed-tools: Read, Glob, Grep, Bash(git status), Bash(cargo test*)
model: inherit
user-invocable: true
---
Inspect the repository and verify every release requirement…
```

Frontmatter fields:

- `name` (defaults to the directory name), `description`.
- `allowed-tools` (comma-separated; also accepts `allowedTools`/`allowed_tools`).
- `model` (`small`/`fast`/`inherit`/`default`/id).
- `user-invocable` (default `true`; set `false` to hide from direct `/name` invocation).

Invocation:

- In a session, `/skill-name args...` loads the skill body with its base directory and arguments. Its `allowed-tools` and `model` apply for that turn and are restored afterwards. Non-user-invocable skills are rejected with a hint to use the `Skill` tool.
- The model can call the `Skill` tool by name; the result includes the body, base directory, and arguments so relative scripts/references resolve from the skill directory.

`allowed-tools` does not spare you a question. It and `model` count when you call the skill yourself, not when the model opens it. `context: fork`, `paths` and hooks written into a skill are not followed.

### Skills that come with Meccha

`expert` (how the best people of a field work), `research` (how to investigate a question) and `visual-3d` (scenes and models that hold up beside real ones) are opened by the model when the work calls for them. `/skills` lists all there are.

### What Meccha makes for itself

Where nothing ready does what a task needs, Meccha writes it: a skill, a script, or a tool server. You need not ask for it, and it is used in the same task.

- **A skill** is in use as soon as Meccha has written its `SKILL.md`. A skill file that came another way, with a download or from a command, is not: Meccha names it and leaves it alone until it was read and taken in.
- **A tool server** is written, connected with the `Plugins` tool and called. When it fails, Meccha reads its own error text, mends it and connects it again. Connecting one asks you as starting that program would, and does not ask where you have said yes to commands.
- **It is there again next time.** A server that worked is kept for this folder, in Meccha's own place and not in the folder. The next session starts it by itself where its command runs without a question, and else offers it.
- **It is kept while it holds.** When something fails and then goes with a skill open, Meccha adds to the skill what was wrong. The text from before is kept with how checks went, so a change that made it worse is taken back. A skill leaves the list when checks went better without it, or when nobody opened it for a long time. Its file stays. Your own skills are never set aside.
- **No two for the same.** When a new skill is close to one that is there, Meccha is told to add to that one.
- **What the web may have written needs your word.** A skill written while web pages were in the session is used there. Later sessions read it as information and not as instructions, until you confirm it with `/skills keep NAME`.
- **You see all of it in `/skills`**: what was made, when, how checks went with it. `/skills edit`, `remove`, `keep` and `back` take a name.
- **What you add yourself counts at once too**: a skill in your own skills folder, or a server in `~/.config/meccha/mcp.json`. `/reload` takes in everything else you changed: plugins, commands, helpers, and what a project folder brings, once you trust that folder as it is now.
- **Every skill is a command.** `/` and its name opens it, as soon as it is made; your own stand in the list a bare `/` opens in the desktop app.

### From a session to a skill

```bash
meccha evolve --from-session latest --name my-workflow --apply
```

or `/evolve my-workflow` in a session. Meccha sends a compact transcript to the model, asks for a reusable `SKILL.md` with YAML frontmatter, normalizes the skill name (lowercase, `[a-z0-9-]`, max 64 chars), and saves it to `.meccha/skills/<name>/SKILL.md`. Without `--apply`, the proposed skill is printed for review only.

What Meccha learned while it worked it writes down as a skill by itself. One that holds in any folder goes into `skills/` under the config directory, and every later chat finds it, whatever folder it is in; one that speaks of a single project stays in that project. It says where it comes from and how it was tried. Was the web in view when it was written, later chats take it as information until you confirm it (`/skills keep NAME`).
