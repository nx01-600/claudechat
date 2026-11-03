# claudechat

Your Claude Code sessions in your phone, through Matrix (Element X). Like Remote Control, but in a
chat app you own, for every session at once.

## What you get on the phone

- **Claude · General**: every session posts here as `[name] message`. This is the chat that rings.
  - One session open: whatever you write goes to it.
  - Several open: start with `name: ...`, quote-reply a session's message, or just write and pick
    from the "¿A cuál sesión?" question (number or name). The choice sticks for 10 minutes.
  - `sesiones` lists open sessions; `usar <name>` picks one.
- **Claude · <folder>**: one room per session, only that session (silent by default). Write there
  to talk to that session directly.
- Permission prompts arrive in both; answer `y <code>` / `n <code>`, or reply `si` / `no` to the
  prompt in General.
- Files: Claude uploads them to Google Drive (`Claude/Archivos compartidos`) and sends the link, so
  they open later even with the PC off. Files you send from the phone are saved locally for Claude.
- "Claude is waiting for you" notices come through a Notification hook.

## How it works

One Rust binary, `claudechat.exe`:

| Part | What it does | Cost |
|---|---|---|
| `daemon` | Matrix bridge: one login, one end-to-end encrypted device, rooms, routing. Started by the first session, exits 60 s after the last one closes | ~20-40 MB, idle CPU ~0 |
| `mcp` | Channel server Claude Code starts in each session; talks to the daemon over a named pipe and starts it if needed | ~2 MB private |
| `hook` | Forwards idle notifications to the daemon, exits at once | - |

`claudechat on` installs a `claude` function in the PowerShell profile that adds
`--mcp-config ~/.claudechat/mcp.json --settings ~/.claudechat/settings.json
--dangerously-load-development-channels server:claudechat server:claudeconnect` to interactive
sessions (Claude Code shows its development-channels notice once per launch). `claude -p`,
`claude mcp ...` and similar pass through untouched, so scripts never register as sessions.

## Setup

1. Element X on the phone; your account and a bot account on matrix.org.
2. wallenv globals: `MATRIX_BOT_USER`, `MATRIX_BOT_PASSWORD`, `MATRIX_OWNER` (`@you:matrix.org`).
   Optional: `MATRIX_HOMESERVER_URL`, `MATRIX_BOT_RECOVERY_KEY` (if the bot account already has
   cross-signing set up, so its device shows as verified).
3. rclone remote `gdrive` (`rclone config create gdrive drive scope=drive.file`).
4. `cd rs && cargo build --release && target/release/claudechat on`
5. Accept the room invites in Element X.

`claudechat off` removes the profile function and stops the daemon. Nothing runs at Windows login.
`claudechat status` shows the daemon and open sessions. Logs: `~/.claudechat/daemon.log`.

## Tests

`cd rs && cargo test --release` (routing rules, IPC, Drive naming, profile editing, and an
end-to-end shim test against a fake daemon).

## Credits

The channel design started from Claude-Matrix-Channel by Bakhtarian (Apache-2.0); see NOTICE.
