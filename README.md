# claudechat

Your Claude Code on your phone, through Matrix (Element X). Like Remote Control, but in a chat app
you own: one general chat for Claude Code as a whole, plus one chat per session.

## What you get on the phone

- **Claude Chat**: a small background Claude Code (Sonnet, no plugins, no window) for quick
  questions, the state of Claude Code, and opening or closing sessions: "abre una sesión nueva en
  `C:\...\proyecto`", "continúa la última en okun", "cierra okun", "¿qué sesiones hay?". It finds
  folders from your memories when you only name the project, and asks before creating a folder.
  Turn it on or off from the claudechat icon in the Windows notification area.
- When it opens a session, a new Warp tab starts `claude --dangerously-skip-permissions` (`-c` /
  `-r <id>` if asked). claudechat accepts Claude Code's startup questions itself (trust a new
  folder, development channels); if the session has not connected after 2 minutes, Claude Chat's
  room gets its screen. Warp is opened through Explorer, so a Warp started this way gets your
  normal environment, not Claude Chat's. If Warp does not respond, Claude Chat can open the
  session in a plain console window instead.
- **Claude · <folder>**: one room per session. Everything that session says, its permission prompts
  (`y <code>` / `n <code>`) and its "waiting for you" notices go there and nowhere else.
- Sessions opened from the phone work in away mode: they answer only on the phone and write nothing
  in the terminal. Tell any other session "no tengo acceso al computador" to switch it.
- Claude Code commands: a message starting with `/` is typed into the session's terminal. If it
  opens a menu (`/model`, `/config`...), the menu arrives numbered with the cursor marked (→).
  Answer with the option's number (`2`, `dos`), or keys: `ar`/`ab` (arriba/abajo), `iz`/`de`,
  `enter`, `esc`, several in one message (`ab ab enter`), typed or spoken. Those answers never
  reach Claude: if the menu already closed they are dropped with a notice, and keys after the one
  that closed it are not pressed. Screens that only show information (`/usage`, `/status`,
  `/stats`, `/cost`, `/help`) arrive as text once loaded and are then closed with Esc, since
  Claude answers nothing while one is open.
- Messages are handled once each: after the PC sleeps or loses the network, the Matrix sync
  resumes where it stopped instead of handing back old messages.
- Voice messages are transcribed on the PC (Whisper large-v3-turbo on the GPU, claudeTalk's model)
  and reach Claude as text; the audio is deleted after 10 minutes unless you ask to keep it.
- Files: small ones arrive inside the chat, big ones as a Google Drive link. Files you send are
  saved in the session's folder.

## How it works

Two Rust binaries in `~/.claudechat/bin`:

| Part | What it does |
|---|---|
| `claudechat daemon` | Matrix bridge: one login, one end-to-end encrypted device, rooms, routing, Whisper, and the Claude Chat process (`claude -p`, stream-json). Runs while the tray or sessions are open, or Claude Chat is on |
| `claudechat mcp` | Channel server Claude Code starts in each session; talks to the daemon over a named pipe |
| `claudechat start` | What a Warp tab opened from the phone runs: `claude` with the channels, accepting the startup questions |
| `claudechat hook` | Forwards idle notifications to the daemon |
| `claudechat-tray` | Notification-area icon: Claude Chat on/off; starts with Windows and keeps the daemon up, so `activate` works from the phone |

`claudechat on` installs a `claude` function in the PowerShell profile that adds the claudechat and
claudeconnect channels to interactive sessions, and accepts the development-channels notice in
the background (`claudechat accept`); trust questions for new folders are still yours. `claude -p`,
`claude mcp ...` and similar pass through untouched.

## Setup

1. Element X on the phone; your account and a bot account on matrix.org.
2. wallenv globals: `MATRIX_BOT_USER`, `MATRIX_BOT_PASSWORD`, `MATRIX_OWNER` (`@you:matrix.org`).
   Optional: `MATRIX_HOMESERVER_URL`, `MATRIX_BOT_RECOVERY_KEY`.
3. rclone remote `gdrive` (`rclone config create gdrive drive scope=drive.file`).
4. Warp, ffmpeg on PATH, and claudeTalk's Whisper model in `%LOCALAPPDATA%\claudeTalk\models`
   (or set `CLAUDECHAT_WHISPER_MODEL`).
5. `cd rs && build.cmd cargo build --release && C:\ccb\release\claudechat.exe on` (whisper.cpp needs
   MSVC, CMake, Ninja, LLVM and the Vulkan SDK; `build.cmd` sets them up).
6. Accept the room invites in Element X.

`claudechat off` removes the profile function, the tray and stops the daemon.
`claudechat hub on|off` is the tray switch from a terminal; writing `activate` or `deactivate` in the
Claude Chat room does the same from the phone. `claudechat status` lists sessions.
Logs: `~/.claudechat/daemon.log`.

## Tests

`cd rs && build.cmd cargo test --release`.

## Credits

The channel design started from Claude-Matrix-Channel by Bakhtarian (Apache-2.0); see NOTICE.
