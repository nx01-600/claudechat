# Matrix / Element X setup

Matrix rooms are end-to-end encrypted. You need two accounts: yours and one for the bot.

## Steps

1. Install Element X on your phone.
2. Create your account on matrix.org (in Element X, or at app.element.io). Example: `@you:matrix.org`.
3. Create a second account for the bot the same way, with its own username and password. Example: `@mybot:matrix.org`. Use a private browser window or another browser so the sessions do not mix.
4. On the PC, in PowerShell, run `.\remoteagent.exe setup` and choose `2` (Matrix).
5. Enter the homeserver URL (default `https://matrix.org`), the bot username, the bot password and your own account (`@you:matrix.org`).
6. Open a new PowerShell window and run `claude` in a project.
7. In Element X, accept the invitations from the bot: first `Claude Chat`, then one room per session.
8. Optional: to verify the bot's device, log in as the bot in app.element.io, create a recovery key, and save it as `MATRIX_BOT_RECOVERY_KEY` in `~/.remoteagent/config.env`.

Only the account in `MATRIX_OWNER` is obeyed.

## Problems

Run `remoteagent doctor`, and read `~/.remoteagent/daemon.log`. If a room is missing, restart with `remoteagent restart` and start a session again.
