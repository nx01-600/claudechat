# Changelog

## 0.3.0

- claudechat is now **remoteagent**: the command, the data folder (`~/.remoteagent`), the settings (`REMOTEAGENT_*`) and the repository.
- `remoteagent install` moves an existing claudechat install over, once: login, chats, settings, PowerShell profile, PATH and tray icon.

## 0.2.1

- Claude Chat runs on the latest Sonnet (the `sonnet` alias, Sonnet 5.6 today).
- Matrix: a message whose encryption key arrives late is fetched again for about a minute instead of being lost; if it still cannot be decrypted, the phone is asked to resend it.
- A slow voice note or file in one chat no longer holds back the other chats.
- Matrix: messages show as read once Claude has them.
- Voice notes: Whisper gets a word list (Claude names and the open sessions), so it spells them better.
- Voice notes left over from an earlier daemon run are deleted at startup.

## 0.2.0

- Telegram transport (new default): a bot chat with one topic per session; without topics, sessions share the chat with a `[name]` prefix and you reply to a message to answer that session. Optional forum supergroup via `TELEGRAM_CHAT_ID`. Tested against a mock Bot API only.
- Matrix / Element X remains available (`CLAUDECHAT_TRANSPORT=matrix`).
- `claudechat setup` wizard: picks the chat app, collects the bot details, installs and turns claudechat on.
- `claudechat doctor`: checks prerequisites and prints the fix for each.
- Settings in `~/.claudechat/config.env` (KEY=VALUE); environment variables, such as those from wallenv, take precedence.
- wallenv, Warp and claudeconnect are optional: without Warp, sessions opened from the phone use a console window; the claudeconnect channel is added only if installed.
- `CLAUDECHAT_HOME` relocates the data folder.
- Telegram buttons: one per menu option plus arrow/Enter/Esc keys; Allow/Deny on permission prompts.
- Replies carry the quoted message to Claude (Telegram and Matrix).
- Phone help (`!ayuda`, `/start`), suggestions for mistyped commands and permission codes, clearer notices.
- Setup installs ffmpeg and downloads the Whisper model; the release zip ships the Visual C++ runtime DLLs.

## 0.1.0

Matrix-only version: Claude Chat general room, one encrypted room per session, local Whisper voice notes, file sharing, remote permission prompts, slash commands and menus relayed to the phone.
