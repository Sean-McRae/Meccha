# Desktop app

The same Meccha in a window of its own, on Windows, macOS and Linux. It uses the same configuration, permissions, skills and saved chats as the terminal.

- **Chat**: replies written live, work as one quiet line that opens into commands, diffs and searches, several chats at once, files and pictures by `@`, paste or drop, skills by `/`, voice.
- **Commands**: everything the terminal interface can do, in the chat: `/` lists it, `!` runs a line in the shell, `#` notes a lesson.
- **Activity**: the plan, changed files, commands, helpers and sources of the chat on screen.
- **Files**: everything Meccha made in the chat and where it lies, to read, look at and play without leaving the window.
- **Permissions**: from Ask first to Full access. What was refused is shown whole and can be allowed for one reply.
- **Search** over all chats, **settings** with a guided first start and a tested model connection, light and dark, and updates from inside the app.

[Install it](install.md#desktop-app) first. How the app is built, packaged and tested is in [`desktop/README.md`](../desktop/README.md).

## The first start

The first start asks three things:

1. **Which model thinks for Meccha.** On this computer: a free program such as Ollama or LM Studio with a model downloaded in it. Online: a service such as Anthropic, OpenAI or OpenRouter, with a key from its website. Meccha tries the connection before it saves it.
2. **Which folder to work in.** A project, a report, a pile of files to sort.
3. **How much it may do on its own.** With the recommended choice it changes files in that folder and asks before a command that changes something.

Then write what you want in your own words. When Meccha needs a yes, it shows the whole command or change above the message box and waits for you.

## What is in it

- **Chat.** Replies as prose, tables and highlighted code, written live. Work shows as one quiet line that opens into its steps: commands with their output, changes as diffs, searches with their hits. Several chats can work at the same time, in the same folder or in others.
- **Commands.** Everything the program can do is in the chat: `/` lists the commands and skills, `!` runs one for the shell, `#` notes a lesson. Their answers stand in the chat.
- **Activity** (Ctrl+J). The plan, the changed files with their diffs, the commands and the sources of the chat on screen, and who works for it: every helper with what it does right now, and every background command. A click opens a helper's whole session, live, with its thoughts and steps, to follow, talk to or stop; or all a command printed, to search and copy.
- **Files** (the other side of that panel). Everything Meccha made in the chat, by the folder it lies in, also what a command or a helper left behind: reports, pictures, videos, tables, code. A click shows it beside the chat: text with its formatting, code in colours, pictures, PDFs, videos and sound. *Open* takes your own program, *Show in folder* the window of your system. Under each reply stand the files it made, and a file or folder a reply names can be clicked where there is one. What appears in the folder while Meccha works counts as made by it, so a file you put there yourself at that time is listed too.
- **Search** (Ctrl+K) over chats and commands, and find in the open chat (Ctrl+F).
- **Kept pictures** (Settings, Computer). What the pictures take that Meccha was shown, a button that deletes them, how long they stay, and a limit for one chat. They stay until you choose otherwise, and those that a report in a chat shows stay then too. The copies you see in a chat are part of it and go only with the chat. When they take more than 2 GB, or your disk is nearly full, the app says so once.
- **Remove from list** or **Delete chat and its pictures** (in the menu of a chat). The first keeps the chat, and search finds it. The second deletes it from this computer for good, after it has said how much goes, and not while the chat is open somewhere else, in a terminal for example.
- **Memory** (in the side bar). What Meccha remembers, as a picture or a list; see below.
- **Settings** (Ctrl+,). Look, model connection, permissions, voice, skills, helpers and connectors, shortcuts, updates. The first start asks for a model and a folder and tests the connection before it saves it.
- **The message box.** `@` names a file, `/` picks a command or a skill, files and pictures can be attached, dropped or pasted. A message written while Meccha works goes into the work at its next step, or waits for its end if you say so.

On macOS the shortcuts use Cmd. Ctrl+/ lists them all.

## Permissions

The button in the message box says what Meccha may do without asking: **Ask first**, **Accept edits**, **Sandbox**, **Plan only**, **Refuse, don't ask** and **Full access**. Each chat has its own choice, and it can change while Meccha works.

Meccha asks in the chat before an action that needs a yes, with the whole command or change, and waits for your answer: once, always for exactly this, or no. When the window is not in front, a notification says that it waits. There is no sandbox on Windows; that choice then works like Accept edits.

A folder that is new to Meccha is not trusted yet: its settings, skills, helpers and connectors stay off until you press **Trust folder**.

The same modes in detail: [Permissions](permissions.md).

## Memory

Three parts, at the top: **Long-term** (what holds everywhere, or in one folder), **This chat**, and **Brains** (what a long piece of work found out, and how it hangs together). The picture and the list show the same. A click opens an entry: what it says, where it comes from, what it is linked with, and what can be done with it. Everything done there has an Undo.

What you say in passing and what goes on holding, a wish, a correction, a name, is kept by itself while you are quiet, in your own words, when "Remember by itself" is on in Settings, Way of working. "Merge what is twice" beside it makes one of two that say the same. **New since yesterday** lists it, with Change, Forget and, where two that said the same became one, Take apart. What holds only for now, and codes and passwords, are not meant to be kept; if something is wrong there, one press takes it away.

By keys: Tab and Enter, + and - to come nearer or go back, 0 for everything, Esc closes.

## Voice

Ctrl+Shift+M, or the microphone in the message box. Words land at the cursor while you speak; Enter keeps them for you to send, Esc takes them away. The first use offers the speech model with its size and source. Speech becomes text on this computer, unless your own configuration names a voice server.

**Voice mode** is a conversation: Ctrl+Shift+J, or the button with the sound lines beside the microphone. Speak, and Meccha works as in any chat, with the same model, tools, permissions and memory, and answers aloud while it writes. Speak while it speaks, and it falls silent and listens; clicking the fox, Esc and writing do the same. "Stop" stops the work and "quiet" keeps it from speaking. While the computer plays something else, it does not listen, and says so. Esc again shows the chat, where you can read and type while the talk goes on. The microphone is open only while voice mode is on; the sign above the message box shows it in every chat, with Mute and End, and a small sign does while another program is in front. What needs your permission is asked aloud, and a "yes" after the question allows it once; what deletes, sends or leaves the project needs the words Meccha names ("push it"). What is too long to be said, and a password are answered on the screen. Meccha cannot tell you from somebody else in the room. If you like to think while you speak, choose "While I hold Space" under Settings, Voice: then nothing is taken for the end until you let go. If something begins to play while you are speaking, that sentence is lost and Meccha asks you to say it again. On a Mac it needs your permission to know what the computer plays; without it, use a headset while a film plays.

**What Meccha listens to, watches along or records** has a line of its own above the message box and in the large view of voice mode, for as long as it goes on, with a Stop. A recording has it in every chat, with the file and the chat it belongs to. Esc ends it too, also between replies, and leaves your draft; in the large view Esc shows the chat first.

The speaker under a reply reads it aloud, and so does the one that appears beside marked text (Ctrl+Shift+L does either). The sentence being read is marked, Space or Esc stops, and pause and speed stand above the message box. Paths, addresses and commands are said as a person says them; long code and long tables are named and passed over, unless they are what you marked. English is read by Meccha's own voice, Everly, which sounds like a person. It is the one that speaks in voice mode and in recordings too. Meccha asks once before it downloads it (72 MB, from huggingface.co) and it then works without the internet; until then, and in every other language, the voices of your computer read. Settings, Voice has 29 more voices, each to be heard first, the speed, and the voices of your computer for each language.

## Where things are kept

Chats and preferences are in the app's own folder (Settings, About and updates, shows where). Deleting a chat in the app leaves the copy that `meccha` keeps for `/resume`.

## Updates

The update button at the bottom of the sidebar looks for the latest release, downloads the installer for your system and offers **Restart to update**. The `meccha` program inside the app is brought up to date with it.
