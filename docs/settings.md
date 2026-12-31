# Settings

`/config` shows every setting on one page, with its value and where it comes
from, and changes it. This page says where things are kept.

## Files and folders

| Path | Purpose |
| --- | --- |
| `~/.config/meccha/config.json` | Persistent provider and app config (`MECCHA_CONFIG_DIR` overrides the config directory) |
| `~/.config/meccha/history.txt` | Interactive input history |
| `~/.config/meccha/projects/<encoded-cwd>/<session-id>.jsonl` | Session transcripts |
| `~/.config/meccha/projects/<encoded-cwd>/<session-id>.files/` | Large tool outputs, background logs, file checkpoints |
| `<project>/MECCHA.md`, `<project>/AGENTS.md` | Project memory (also read from ancestor directories) |
| `<project>/.meccha/MECCHA.md`, `<project>/.meccha/rules/*.md` | Project memory and rules |
| `<project>/.meccha/MECCHA.local.md` | Local memory (not meant to be shared) |
| `<project>/.meccha/settings.json`, `.meccha/settings.local.json` | Project and local settings |
| `~/.config/meccha/settings.json` | User settings |
| `<project>/.meccha/mcp.json`, `~/.config/meccha/mcp.json` | MCP server definitions |
| `<project>/.meccha/skills/<name>/SKILL.md` | Project skills |
| `<project>/.meccha/commands/*.md` | Project slash commands |
| `<project>/.meccha/agents/*.md` | Project subagents |
| `~/.config/meccha/projects/<folder>/notes-…/` | What Meccha remembers about a folder: your [lessons](sessions.md#lessons), its notes, the notes of its agents |
| `~/.config/meccha/{skills,commands,agents,rules}` | User-level equivalents |

Skills, commands, and agents from every ancestor directory's `.meccha/` directory are also loaded. Extra directories passed with `--add-dir` contribute their `.meccha/skills`, `.meccha/commands`, `.meccha/agents`, and project memory.

On Windows, `~/.config/meccha` is `%APPDATA%\meccha`.

`--bare` starts without any of this: no memory, skills, commands, agents, settings or MCP servers from these places. The built-in agents and tools remain.

## `config.json`

```json
{
  "provider": {
    "protocol": "anthropic",
    "base_url": "http://127.0.0.1:8731",
    "model": "local-model",
    "small_model": "local-model",
    "auth": "none",
    "api_key": null,
    "api_key_env": null,
    "max_tokens": 32000,
    "context_window": 524288,
    "headers": {}
  },
  "auto_verify": true,
  "permission_mode": null,
  "max_turns": null,
  "max_parallel_agents": "auto",
  "theme": null,
  "background": null
}
```

`max_parallel_agents` is how many agents (the main agent included) may talk to the model at once: `"auto"` (the default) or a number. See [Swarm scheduling](agents.md#swarm-scheduling).

`theme` stores the theme (`fox`, `paper`, `signal` for every kind of color vision, or `terminal`, which uses the sixteen colors of your terminal), `theme_mode` is `light` or `dark` when it should not follow the terminal, and `background` is a background to paint: `midnight`, `graphite`, `forest`, `plum`, `ocean`, `theme` (the theme's own) or a `#rrggbb` color. Change them with `/appearance`, which shows every choice as you move. Meccha asks the terminal whether it is light or dark; where a terminal does not say, `MECCHA_THEME=light` or `dark` does.

`motion` is how much moves: `full`, `subtle` (colors change, nothing travels; the default over ssh) or `off` (only the elapsed time, once a second). It covers the working mark, the fox, the waveform and the browser's cursor; `/appearance motion subtle` sets it, `MECCHA_MOTION` for one start. `"screen_reader": true` (or `MECCHA_SCREEN_READER=1`) prints plain lines, without boxes or running counts (`/appearance screen-reader on`).

More keys, all optional:

| Key | What it does |
| --- | --- |
| `fallback_model` | The model to switch to once if the first one fails during a turn |
| `polish` | [Prompt polish](terminal.md#prompt-polish): a mode, or an object with `mode`, `model` and `timeoutSecs` |
| `camera` | `true` lets Meccha open your camera when you ask for it (new, off until you choose it) |
| `lookFirst` | `false` turns off [looking before the work starts](tools.md#looking-first-comparing-and-keeping-what-worked) |
| `standingRules` | `false` stops Meccha from picking out what you want kept to for as long as the work goes on (`/rules` lists it) |
| `research` | Which search services are asked (`backends`) and keys for them |
| `browser` | [The browser](computer-and-browser.md#browser): `keep_logins`, `cursor`, `cookie_banners` and how it is started |
| `computer` | [The desktop](computer-and-browser.md#the-desktop): `own_cursor`, `shared_mouse` (`ask`, `idle` or `never`), `pictures`: how many days the pictures it was shown stay after a chat was last used, or `keep` (the default: until you delete them), and `pictures_limit`: how many megabytes those of one chat may take before the oldest go (none) |
| `voice` | [Voice](terminal.md#voice). Read only from this file, never from a project's settings |
| `daemon` | [Missions in the background](missions.md) |

Rules for what Meccha may do stand in `settings.json`; see [Permissions](permissions.md). Hooks and MCP servers are described in [Hooks and MCP](hooks-and-mcp.md).
