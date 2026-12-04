# Telegram setup

Telegram bot chats are not end-to-end encrypted. If that matters, use [Matrix / Element X](element-x.md). Telegram support is new and has been tested against a mock Bot API, not yet against real Telegram.

## Steps

1. Install Telegram on your phone and sign in.
2. Open a chat with `@BotFather` (the official bot with a blue check).
3. Send `/newbot`. Choose a display name, then a username ending in `bot`.
4. BotFather replies with a token such as `123456:ABC...`. Treat it like a password.
5. On the PC, in PowerShell, run `.\claudechat.exe setup` and choose `1` (Telegram).
6. Paste the token when asked.
7. Open your new bot in Telegram and send `/start` (or any message). Setup detects it and shows the name and numeric id of the sender.
8. Answer `y` if that is you. Only that id is obeyed; everyone else is ignored.
9. The bot greets you. Open a new PowerShell window and run `claude` in a project: the session gets its own chat.

## Topics

If your chat with the bot has topics, each session appears as its own topic and Claude Chat stays in the main chat. To enable topics for a private chat, turn on topic mode for the bot in BotFather (Bot Settings) if it is offered for your bot.

If topics are unavailable, all sessions share the main chat. Each session message starts with `[name]`. Reply to one of its messages to answer that session.

## Group variant

To use a forum group instead of the private chat:

1. Create a group, enable Topics in its settings (it becomes a forum supergroup).
2. Add the bot and make it admin with the Manage Topics right.
3. Put the group id in `TELEGRAM_CHAT_ID` in `~/.claudechat/config.env` (supergroup ids look like `-100...`), then run `claudechat restart`.

Only messages from `TELEGRAM_OWNER_ID` in that chat are read.

## Limits

- Files you send to the bot: up to 20 MB (Telegram Bot API download limit).
- Files the bot sends: up to 50 MB; larger ones go through Google Drive if rclone is set up.
- Voice notes are transcribed on the PC; setup installs ffmpeg and downloads the Whisper model.
- Menus and permission prompts come with buttons: tap one instead of typing.
- Reply to any message and Claude gets the quoted text with your answer.

## Problems

Run `claudechat doctor`, and read `~/.claudechat/daemon.log`.
