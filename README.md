# claudechat

Talk to your Claude Code sessions from your phone through Matrix (Element X), one chat per session,
and receive files as Google Drive links you can open even when the PC is off.

## How it works

- `claudechat` starts Claude Code with a channel MCP server (`channel/server.ts`). Plain `claude` does not load it,
  so nothing runs unless you ask for it. The server exits with the session.
- Each session is named after the folder it runs in and gets its own Matrix room, `Claude · <folder>`, plus its own
  bot device (so end-to-end encryption works with several sessions open). Pick a session by opening its room.
- Only `MATRIX_OWNER` is accepted, and only inside the session's own room.
- `share_file` uploads a file with rclone to `gdrive:Claude/Archivos compartidos` and posts the share link.
- Permission prompts are relayed to the room; answer `y <id>` or `n <id>`.

## Setup

1. Install Element X on the phone, create your account and a bot account on matrix.org.
2. Fill the wallenv globals `MATRIX_BOT_USER`, `MATRIX_BOT_PASSWORD`, `MATRIX_OWNER` (optional: `MATRIX_HOMESERVER_URL`,
   default `https://matrix.org`).
3. `cd channel && bun install` (the native Matrix crypto package needs `bun pm trust @matrix-org/matrix-sdk-crypto-nodejs`).
4. rclone with a Google Drive remote named `gdrive` (`rclone config create gdrive drive scope=drive.file`).
5. Put `claudechat.cmd` on the PATH (it is copied to `~/bin`).

Then run `claudechat` in any project folder and accept the room invite in Element X.

Optional env: `CLAUDECHAT_SESSION` (room name override), `CLAUDECHAT_DRIVE_DIR`, `CLAUDECHAT_RCLONE`.
State lives in `~/.claude/channels/claudechat/sessions/<name>/`.

## Tests

`cd channel && bun test && bunx tsc --noEmit`
