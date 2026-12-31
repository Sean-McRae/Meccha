# Security

## Report a hole

Please do not open a public issue. Use GitHub's private form instead:
[Report a vulnerability](https://github.com/Sean-McRae/Meccha/security/advisories/new)
(on the repository page under **Security**). Only you and the maintainer see it.

It helps to say:

- the version (`meccha version`) and your system;
- what somebody could do with the hole, and what they need for it;
- the steps that show it, as few as possible.

Leave out real keys, passwords and other people's data.

You can discuss the fix in the same place. The changelog names the hole once a
version with the fix is out.

## Versions that get fixes

Only the newest release. Fixes come as a new version, not as patches for older
ones. `meccha update`, or the update button in the app, installs it.

## What counts

Meccha runs commands and programs with your rights, so it matters what makes it
do so. Examples of holes:

- something runs, is sent or is changed without the question your settings call for;
- a deny rule can be got round;
- a folder, web page or file makes Meccha act against you;
- a secret reaches the model, a log or a server it was not meant for.

What Meccha protects against, and what it does not, is written down in
[Permissions](docs/permissions.md) and [the security model](docs/design/security.md).
A limit named there is known; a way to make it smaller is welcome as an idea.
