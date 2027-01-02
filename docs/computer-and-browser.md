# Computer and browser

Meccha can work in a real browser and in the programs on your desktop. It has
its own pointer in both, and works beside you rather than with your mouse.
What it may do there follows your [permissions](permissions.md): working in a
site or a program is one yes; sending, deleting for good, giving access and
paying are asked on their own.

## Browser

The `Browser` tool drives a real Chrome or Chromium. It finds an installed one by itself, a Playwright cache included, fetches one where there is none, and shows a window when there is a display. The window opens behind yours and comes to the front when you ask to see it.

- **What it can do:** navigate, search, read the page as a short list of controls and text, act on an element by number or by describing it ("Save", "Delete Invoice 47"), fill a whole form in one call, scroll, drag, upload, download, handle dialogs and popups, work across frames and tabs, take screenshots the model sees, record network traffic (HAR), and play a game or test an animation with timed input, seen as a strip of pictures.
- **Every action answers with what it changed on the page,** and says plainly when a click was blocked, a button was disabled or nothing happened.
- **Logins** are kept from one session to the next, readable by you alone, when somebody sits at the terminal. `/browser private` keeps none for now, `/browser forget` deletes them, and `"browser": {"keep_logins": false}` in `config.json` turns it off. Runs without a person start with an empty profile. `MECCHA_BROWSER_PROFILE_DIR` names a profile folder of your own.
- **Files:** pages you just wrote open too, as `file://`, from the working folder and the scratch folder only.
- **Passwords** typed into a password field show as dots everywhere.
- **Robot checks** are never solved or worked around. The agent says so, and you can go on in the window yourself.
- **Cookie banners** are the agent's to answer. `"browser": {"cookie_banners": true}` has them answered by themselves.
- **If the window is closed or Chrome crashes,** the next call opens a new one and says so.
- **Meccha's cursor** glides to what the agent uses and shows presses, drags, typing and scrolling; pages, the agent and its screenshots never see it. `MECCHA_BROWSER_CURSOR=0`, or `"browser": {"cursor": false}`, turns it off.

For the agent, `help` returns a one-page guide and `help {about}` any part of the full contract. How it works inside: [Browser](design/browser.md).

## The desktop

The `Computer` tool works the programs on your desktop: screenshots, mouse and keyboard, and controls by their name. It is there on Windows (also from WSL), macOS, and Linux with X11; on Wayland it works controls by name only, the rest with your own mouse.

- **Beside you.** Where a program allows it, Meccha acts in its window without your mouse or your focus, and shows its own pointer there. Where it does not, Meccha asks before it takes your mouse and says why. `"computer": {"shared_mouse": "never"}` rules that out, and `"own_cursor": false` hides its pointer.
- **On a screen of its own.** An agent can open a desktop that nobody sees and work with programs there, several agents at once, each on its own: your screen, mouse, keyboard and clipboard stay yours, and when the agent is done the programs it started there end with it. It works on Windows, and on Linux where the program Xvfb is installed (package `xvfb` or `xorg-server-xvfb`); macOS has no such thing. Browsers start there without your sign-ins. On Windows nothing there has a real mouse, so many games do not work, and apps of the Store, the Explorer and whatever asks for an administrator open only on your screen: the agent is told so, and nothing opens in front of you instead.
- **It looks before it presses.** Rows and buttons are found by name, and checked once more right before the press; if something else is there by then, nothing is pressed and the agent is told.
- **What it saw it can show later.** Every picture of a program or a page stays in full size with the chat, so a report or a guide can show how it looked at the time: with the place marked, a small part enlarged, and tokens or names covered. How long they stay is a [setting](settings.md): 30 days after the chat was last used, 90, or until you delete them.
- **It can listen** to what a program plays, never to your microphone.

What does not work everywhere yet is under [Known limits](troubleshooting.md#known-limits). How it works inside: [Computer](design/tools.md#computer-srctoolscomputerrs-cratesdesk).
