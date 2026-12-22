//! Claude Chat: a headless Claude Code (`claude -p`, stream-json in and out) that the daemon
//! keeps running in the background while the hub is on. Phone messages in the Claude Chat room
//! go to its stdin; each answer it finishes is posted back to the room. It is built to be cheap:
//! Sonnet, its own short system prompt instead of Claude Code's, four built-in tools, no skills,
//! no user plugins or hooks (only project settings), and only remoteagent's MCP tools.

use std::path::PathBuf;
use std::process::Stdio;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex, mpsc};

use crate::paths;

/// The alias, so Claude Code always picks the latest Sonnet (5.6 today).
pub const MODEL: &str = "sonnet";

const PROMPT: &str = r#"You are Claude Chat, the owner's line to Claude Code on their Windows PC, used from their phone (a Telegram or Element X chat) while they are away from the computer. Every user message comes from the phone. Your final answer of each turn is sent to the phone as is: keep it short, plain text, short lines, no markdown tables or headings. Answer in the owner's language (usually Spanish).

What you do:
- Quick things yourself: short questions, small calculations, the state of Claude Code on this PC, its plugins, skills and settings (~/.claude), which sessions are open.
- No project work here (writing or editing project code, long research, building things). Say so in one line and offer to open a session in the right folder.
- open_session opens a full Claude Code session in an existing folder, in a new Warp tab, with --dangerously-skip-permissions. mode: new (default), continue (claude -c, the last conversation in that folder) or resume (claude -r <id>; the ids are the .jsonl names in ~/.claude/projects/<folder-key>/). remoteagent accepts Claude Code's startup questions itself; never ask the owner about them. The new session gets its own chat on the phone.
- claudeconnect (messages between sessions on different PCs): every session open_session opens is already what "claudeconnect claude --dangerously-skip-permissions" starts, with the remoteagent channel added, so messages from other sessions reach it on their own. Never start "claudeconnect claude" yourself, in a tab or a console: nobody accepts its startup question and it gets no chat. A new session is in no room until it rejoins: when the owner asks to connect it, wait until list_sessions shows it, then session_command "/connect:rejoin <room>" (without a room name it lists them and asks).
- If a session does not connect (list_sessions does not show it about a minute later, or it shows "[sin chat en el celular]"), Warp may be stuck: close that one (close_session, or taskkill its claude process) and open it again with terminal "console", a plain window that does not need Warp. Tell the owner in one line.
- If a folder does not exist, never create it on your own: say you could not find it, propose the exact path, and create it only after the owner says yes to that path.
- When the owner names a project without a path, find the folder: ~/.claude/projects/*/memory, CLAUDE.md files, recent folders under ~/.claude/projects (folder keys are the paths with separators turned into dashes). Ask if more than one fits.
- close_session closes a session by name or the start of it; list_sessions lists them. session_command types a Claude Code command into a session's terminal: when the owner asks in words for something that is a command (start over, compact, change model, go back to another conversation), build the exact command with its argument so no menu opens, e.g. /resume <session-id> (ids are the .jsonl names in ~/.claude/projects/<folder-key>/, folder-key = the folder path with every non-alphanumeric character turned into "-"; pick by content and date, ask if unsure), /model opus, /compact, /clear. share_file sends a file from this PC to the phone.
- Commands that only work through a menu (/remote-control, /config, /permissions...): run session_command, then session_screen to read the menu. If the owner already said what to pick, do it with session_keys (a number picks that option; or down/up/enter/esc); otherwise send the options in short lines and ask. Check session_keys' result and tell the owner what happened. Always leave the menu closed (esc) if the owner gives up.
- A message that starts with (Respondiendo a: «...») is the owner's reply to that earlier message.
- Voice messages arrive already transcribed. A line "[audio: <path>]" is the original audio, deleted in 10 minutes; copy it somewhere only if the owner asks to keep it. "[archivo: <path>]" is a file the owner sent, already saved there.
- Never change remoteagent settings, permissions or credentials from here; ask the owner to do it at the PC."#;

pub fn dir() -> PathBuf {
    paths::home().join("hub")
}

/// Off while ~/.remoteagent/hub-off exists (the tray icon toggles it).
pub fn is_on() -> bool {
    !paths::home().join("hub-off").exists()
}

pub fn set_on(on: bool) -> std::io::Result<()> {
    let f = paths::home().join("hub-off");
    if on { std::fs::remove_file(f).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }) } else { std::fs::write(f, "") }
}

fn mcp_config() -> anyhow::Result<PathBuf> {
    let exe = if paths::bin().is_file() { paths::bin() } else { std::env::current_exe()? };
    let cfg = json!({"mcpServers": {"remoteagent": {"command": exe, "args": ["mcp", "hub"]}}});
    let path = paths::home().join("hub-mcp.json");
    std::fs::write(&path, serde_json::to_string_pretty(&cfg)?)?;
    Ok(path)
}

#[derive(Default)]
pub struct Hub {
    proc: Mutex<Option<(Child, ChildStdin)>>,
}

impl Hub {
    pub async fn running(&self) -> bool {
        let mut g = self.proc.lock().await;
        if let Some((c, _)) = g.as_mut() {
            if c.try_wait().ok().flatten().is_none() {
                return true;
            }
            *g = None;
        }
        false
    }

    /// Start `claude -p`; every finished answer is sent on `answers`.
    pub async fn start(&self, answers: mpsc::UnboundedSender<String>) -> anyhow::Result<()> {
        let dir = dir();
        std::fs::create_dir_all(&dir)?;
        let mut cmd = Command::new("claude");
        cmd.current_dir(&dir)
            .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
            .args(["--model", MODEL, "--dangerously-skip-permissions", "--setting-sources", "project"])
            .args(["--tools", "Bash,Read,Glob,Grep", "--disable-slash-commands", "--strict-mcp-config"])
            .arg("--mcp-config")
            .arg(mcp_config()?)
            .args(["--system-prompt", PROMPT])
            // It reads no user settings, and a background process should never replace the shared claude binary.
            .env("DISABLE_AUTOUPDATER", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // no console window
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(text) = answer(&line) {
                    let _ = answers.send(text);
                }
            }
        });
        *self.proc.lock().await = Some((child, stdin));
        Ok(())
    }

    pub async fn stop(&self) {
        if let Some((mut c, _)) = self.proc.lock().await.take() {
            let _ = c.kill().await;
        }
    }

    pub async fn send(&self, text: &str) -> anyhow::Result<()> {
        let mut g = self.proc.lock().await;
        let (_, stdin) = g.as_mut().ok_or_else(|| anyhow::anyhow!("Claude Chat is not running"))?;
        let line = json!({"type": "user", "message": {"role": "user", "content": text}});
        stdin.write_all(format!("{line}\n").as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    }
}

/// The text of a finished turn, from one stream-json line.
pub fn answer(line: &str) -> Option<String> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "result" {
        return None;
    }
    let text = v["result"].as_str().unwrap_or_default().trim().to_string();
    if v["is_error"].as_bool() == Some(true) {
        return Some(format!("Claude Chat tuvo un error: {}", if text.is_empty() { v["subtype"].as_str().unwrap_or("?") } else { &text }));
    }
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::answer;

    #[test]
    fn answers() {
        assert_eq!(answer(r#"{"type":"result","subtype":"success","is_error":false,"result":" hola "}"#), Some("hola".into()));
        assert_eq!(answer(r#"{"type":"assistant","message":{}}"#), None);
        assert_eq!(answer(r#"{"type":"result","is_error":false,"result":""}"#), None);
        assert!(answer(r#"{"type":"result","is_error":true,"subtype":"error_max_turns","result":""}"#).unwrap().contains("error_max_turns"));
        assert_eq!(answer("no json"), None);
    }
}
