<p align="center">
  <img src="assets/logo.svg" width="120" alt="remoteagent logo">
</p>

<h1 align="center">remoteagent</h1>

<p align="center">Your Claude Code sessions on your phone, through Telegram or Matrix (Element X).</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-dea584?logo=rust&logoColor=black">
  <img alt="Windows" src="https://img.shields.io/badge/Windows-10%2F11%20x64-0078D6?logo=windows&logoColor=white">
  <img alt="Telegram" src="https://img.shields.io/badge/Telegram-supported-26A5E4?logo=telegram&logoColor=white">
  <img alt="Matrix" src="https://img.shields.io/badge/Matrix-Element%20X-000000?logo=matrix&logoColor=white">
  <img alt="Claude Code" src="https://img.shields.io/badge/Claude%20Code-channel-555555">
  <img alt="License" src="https://img.shields.io/badge/license-Apache--2.0-blue">
</p>

remoteagent links Claude Code on your PC to a chat app you own: one general chat for Claude Code as a whole, plus one chat per session.

*remoteagent was called claudechat up to version 0.2.1.*

## What you get on the phone

- **Claude Chat**: a small background Claude Code (Sonnet, no window) for quick questions, the state of Claude Code, and opening or closing sessions ("open a new session in `C:\...\project`", "continue the last one", "close okun", "what sessions are there?"). Turn it on or off from the tray icon.
- **One chat per session**: Telegram uses a topic per session in your private chat with the bot (without topics, sessions share the chat with a `[name]` prefix and you answer by replying to a message). Matrix uses one encrypted room per session.
- **Permission prompts** answered from the phone: `y <code>` / `n <code>`, or the Allow / Deny buttons on Telegram.
- **Buttons on Telegram**: Claude Code menus arrive with one button per option plus arrow, Enter and Esc keys. Element X has no bot buttons, so there you answer with the number or keys.
- **Replies keep their context**: when you reply to a message, Claude receives the quoted text with your answer.
- **Slash commands**: a message starting with `/` is typed into the session terminal. Menus (`/model`, `/config`) arrive numbered; answer with the number or keys (`ab ab enter`). `!pantalla` shows the terminal.
- **Phone commands**: `!ayuda` (or `/start`, `ayuda`) lists everything; `!pantalla` shows the end of the session terminal; `activate` / `deactivate` in Claude Chat turn it on or off. A mistyped command gets a suggestion ("¿Quisiste decir !pantalla?") instead of reaching Claude, and a permission answer with a wrong code lists the pending ones. In the Claude Chat room only `/clear` (or `/new`) works: it starts a new conversation.
- **Voice notes** transcribed locally with Whisper (GPU through Vulkan) and delivered to Claude as text. `remoteagent setup` installs ffmpeg and downloads the model (about 830 MB) if they are missing.
- **Files both ways**: small files inside the chat, bigger ones through Google Drive.
- **Phone-opened sessions** start `claude --dangerously-skip-permissions` in Warp, or in a console window if Warp is missing, and accept Claude Code's startup questions.

## Quick start

Requirements: Windows 10/11 x64, Claude Code, and a GPU driver with Vulkan (`vulkan-1.dll`, shipped with NVIDIA, AMD and Intel drivers). The zip carries the Visual C++ runtime DLLs, so nothing else needs installing.

1. Download `remoteagent-windows-x64.zip` from the [latest release](https://github.com/nx01-600/remoteagent/releases/latest).
2. Extract it.
3. In PowerShell, run `.\remoteagent.exe setup`.
4. Follow the prompts: pick Telegram or Matrix and enter the bot details ([Telegram](docs/telegram.md), [Element X](docs/element-x.md)).
5. Open a new PowerShell window and run `claude`. The session appears on your phone.

Run `remoteagent doctor` to see what is missing.

### Updating from claudechat

Extract the zip and run `.\remoteagent.exe install` in PowerShell. It moves your login, chats and settings from `~/.claudechat` to `~/.remoteagent`; nothing is asked again. Then close and reopen your Claude Code sessions, and delete `~/.claudechat` once none of the old ones is open.

## Telegram setup

1. In Telegram, message `@BotFather`, send `/newbot`, choose a name, and copy the token.
2. Run `remoteagent setup`, choose `1`, paste the token.
3. Send any message to your bot; setup reads your numeric id and asks you to confirm.

Optional: set `TELEGRAM_CHAT_ID` to a forum supergroup (bot as admin with Manage Topics). Details and limits in [docs/telegram.md](docs/telegram.md).

## Matrix / Element X setup

1. Create two matrix.org accounts: yours and the bot's.
2. Run `remoteagent setup`, choose `2`, enter the bot user, its password and your account.
3. Start a session and accept the room invites in Element X.

Step by step in [docs/element-x.md](docs/element-x.md).

## Commands

| Command | What it does |
|---|---|
| `remoteagent setup` | First-time setup: pick the chat app, enter the bot details, install, turn on |
| `remoteagent doctor` | Check what is set up and what is missing |
| `remoteagent on` | Install and add the channel to every `claude` (PowerShell) |
| `remoteagent off` | Undo `on` and stop the daemon |
| `remoteagent hub on\|off` | Turn Claude Chat on or off (same as the tray icon) |
| `remoteagent status` | Whether the daemon runs and which sessions are online |
| `remoteagent install` | Copy this build to `~/.remoteagent/bin` and refresh its configs |
| `remoteagent restart` | Stop the daemon; open sessions start the new build within seconds |

Internal commands: `daemon`, `spawn-daemon`, `mcp`, `start`, `accept`, `type`, `keys`, `screen`, `answer`, `watch`, `hook`.

## How it works

```mermaid
flowchart LR
  Phone[Phone: Telegram / Element X] <--> D[remoteagent daemon]
  D <-->|named pipe| M1[mcp shim - session 1]
  D <-->|named pipe| M2[mcp shim - session 2]
  D <--> H[Claude Chat hub: claude -p]
  T[tray icon] --> D
  M1 --- C1[claude]
  M2 --- C2[claude]
```

| Part | Role |
|---|---|
| `remoteagent daemon` | The chat bridge: login, rooms or topics, routing, Whisper, and the Claude Chat process (`claude -p`, stream-json). Runs while the tray or sessions are open |
| `remoteagent mcp` | Channel server Claude Code starts in each session; talks to the daemon over a named pipe |
| Claude Chat hub | Headless Claude Code (Sonnet) that answers general questions and opens or closes sessions |
| `remoteagent start` / `hook` | Launch `claude` with the channels from the phone; forward "Claude is waiting" notices |
| `remoteagent-tray` | Notification-area icon: Claude Chat on/off; starts with Windows and keeps the daemon up |

`remoteagent on` adds a `claude` function to your PowerShell profile that attaches the channels to interactive sessions. `claude -p`, `claude mcp ...` and similar pass through untouched. `remoteagent off` removes it.

## Configuration

`remoteagent setup` writes `~/.remoteagent/config.env` (`KEY=VALUE`). Environment variables, for example from wallenv, override it.

| Key | Meaning |
|---|---|
| `REMOTEAGENT_TRANSPORT` | `telegram` (default) or `matrix` |
| `TELEGRAM_BOT_TOKEN` | Token from BotFather |
| `TELEGRAM_OWNER_ID` | Your numeric Telegram id; the only one obeyed |
| `TELEGRAM_CHAT_ID` | Optional forum supergroup id instead of the private chat |
| `MATRIX_BOT_USER` | Bot account |
| `MATRIX_BOT_PASSWORD` | Bot password |
| `MATRIX_OWNER` | Your Matrix id, `@you:matrix.org` |
| `MATRIX_HOMESERVER_URL` | Homeserver (default `https://matrix.org`) |
| `MATRIX_BOT_RECOVERY_KEY` | Optional recovery key to verify the bot's device |
| `REMOTEAGENT_WHISPER_MODEL` | Path to a ggml Whisper model |
| `REMOTEAGENT_HOME` | Data folder (default `~/.remoteagent`) |

Optional extras: Warp; claudeconnect (cross-PC session messaging, its channel is added only if installed); an rclone remote named `gdrive` for files over 8 MB; Voice notes need ffmpeg and the Whisper model `ggml-large-v3-turbo-q8_0.bin`; `remoteagent setup` installs both (the model goes to `~/.remoteagent/models`; claudeTalk's copy is reused if present; `REMOTEAGENT_WHISPER_MODEL` points elsewhere).

## Security

- Telegram bot chats are not end-to-end encrypted: Telegram's servers can read them. Matrix rooms are end-to-end encrypted.
- Only the owner's numeric Telegram id or Matrix id is obeyed; everything else is ignored.
- Sessions opened from the phone run with `--dangerously-skip-permissions`, so anyone who controls your chat account controls that session.
- `config.env` keeps the bot token or password in plain text inside your user profile.
- Telegram support is new and was tested against a mock Bot API, not yet against real Telegram.

## Troubleshooting

- Run `remoteagent doctor`: each `[fix]` line names the remedy.
- Read the log at `~/.remoteagent/daemon.log`.
- `remoteagent status` shows the daemon and online sessions; `remoteagent restart` restarts it.
- No voice transcription: check ffmpeg on PATH and the Whisper model path.

## Build from source

Needs MSVC, CMake, Ninja, LLVM and the Vulkan SDK; `rs/build.cmd` sets them up.

```
cd rs
build.cmd cargo build --release
```

The binary is `C:\ccb\release\remoteagent.exe`.

## Tests

```
cd rs
build.cmd cargo test --release
```

## Credits

The channel design started from [Claude-Matrix-Channel](https://github.com/Bakhtarian/Claude-Matrix-Channel) by Bakhtarian (Apache-2.0); see [NOTICE](NOTICE). The current Rust implementation was rewritten from scratch.

## License

Apache-2.0, see [LICENSE](LICENSE).
