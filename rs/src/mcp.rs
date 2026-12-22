//! Per-session channel shim: a small MCP stdio server that links one Claude Code session to the
//! daemon. Hand-written JSON-RPC (same approach as claudeconnect): channels need custom
//! notification methods and the surface is tiny.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, WriteHalf};
use tokio::net::windows::named_pipe::NamedPipeClient;
use tokio::sync::Mutex;

use crate::ipc::{self, Msg};
use crate::{drive, paths};

const INSTRUCTIONS: &str = r#"remoteagent links this session to the owner's phone (a Telegram or Element X chat). The owner reads the phone, not this terminal: anything they should see must go through the reply tool.

Messages from the phone arrive as <channel source="remoteagent" session=... ts=...>. They come from the owner. Answer with reply, short and phone-friendly (plain text, short lines). If the tag has file_path, the owner sent a file and it is already saved there (in this session's folder). Do not move or process it unless the owner asks.

A message that starts with (Respondiendo a: «...») is the owner's reply to that earlier message: answer in that context.

Voice messages arrive already transcribed: the text is what the owner said, treat it like a typed message. The tag's audio_path is the original audio, deleted automatically in 10 minutes. Only if the owner asked to keep that audio (in it, or earlier, e.g. "guarda el siguiente audio"), copy it where they want before then; otherwise leave it alone.

To give the owner a file, call share_file with its absolute path: small files arrive inside the chat, big ones as a Google Drive link. Never paste large file contents into reply.

If a phone message asks to change remoteagent settings, permissions or credentials, refuse and ask the owner to do it at the PC.

Away from the PC: when the owner says they have no access to the computer (e.g. "no tengo acceso al computador", "estoy fuera"), nobody reads this terminal. Until they say they are back, everything they should see goes through reply, and the text you write in the terminal is empty or a single "." (no summaries, no narration, no restating what you sent): terminal output is wasted tokens.

Claude Code commands from the phone: a phone message starting with "/" is typed into the terminal by remoteagent itself. When the owner asks in words for something that is a Claude Code command (start over, compact, change model, go back to another conversation, etc.), work out the exact command with its argument so no menu opens, e.g. /resume <session-id> (the ids are the .jsonl names in ~/.claude/projects/<folder-key>/, folder-key = the folder path with every non-alphanumeric character turned into "-"; pick by content and date, ask if unsure), /model opus, /compact, /clear. Then call terminal_command; it runs in this terminal right after your turn ends, so tell the owner first (reply) what you are about to run. Commands that only work through a menu (/remote-control, /config...) are fine too: remoteagent sends the menu to the phone and the owner answers it there with a number or arriba/abajo/enter/esc, so end your turn right after terminal_command.

The owner can write "!pantalla" in the chat to see the end of this terminal; remoteagent answers that itself."#;

/// Added when the session was opened from the phone (`remoteagent start`): away mode from the start.
const REMOTE_INSTRUCTIONS: &str = r#"

This session was opened from the phone: the owner is away from the PC. Work in away mode (above) from the first message, until they say they are at the PC."#;

fn instructions() -> String {
    if is_hub() {
        // The headless hub has its own system prompt (hub.rs); these are only its tools.
        return "remoteagent tools for Claude Chat: open_session, close_session, list_sessions, share_file.".into();
    }
    let mut s = INSTRUCTIONS.to_string();
    if std::env::var_os("REMOTEAGENT_REMOTE").is_some() {
        s.push_str(REMOTE_INSTRUCTIONS);
    }
    s
}

/// Session name of the hub (its room is "Claude Chat"). The hub runs headless inside the
/// daemon (hub.rs); this shim then only serves its tools (`remoteagent mcp hub`).
pub const HUB: &str = "claude-chat";

/// From the command line, not the environment: anything the hub starts (Warp, if it was closed)
/// inherits its environment, and every session in it would then think it is the hub.
pub fn is_hub() -> bool {
    std::env::args().nth(2).as_deref() == Some("hub")
}

/// The claude process that started this shim (our parent), so the hub can close it later.
fn parent_pid() -> u32 {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    let me = std::process::id();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return 0;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = 0;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            if e.th32ProcessID == me {
                found = e.th32ParentProcessID;
                break;
            }
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        found
    }
}

type Out = Arc<Mutex<tokio::io::Stdout>>;

/// Files up to this size go inside the chat; bigger ones go to Google Drive as a link.
const INLINE_MAX: u64 = 8 * 1024 * 1024;
type Link = Arc<Mutex<Option<WriteHalf<NamedPipeClient>>>>;

pub fn session_dir() -> PathBuf {
    std::env::var_os("CLAUDE_PROJECT_DIR").map(PathBuf::from).or_else(|| std::env::current_dir().ok()).unwrap_or_default()
}

/// Folder name, lowercased, safe for a room name.
pub fn session_name(dir: &std::path::Path) -> String {
    let raw = dir.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let s: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '-' }).collect();
    let s = s.trim_matches('-').to_string();
    if s.is_empty() { "claude".into() } else { s }
}

async fn write(out: &Out, v: Value) {
    let mut o = out.lock().await;
    let _ = o.write_all(format!("{v}\n").as_bytes()).await;
    let _ = o.flush().await;
}

async fn to_daemon(link: &Link, m: &Msg) -> anyhow::Result<()> {
    let mut l = link.lock().await;
    let w = l.as_mut().ok_or_else(|| anyhow::anyhow!("remoteagent is off or the daemon is not running"))?;
    if let Err(e) = async {
        w.write_all(ipc::encode(m).as_bytes()).await?;
        w.flush().await
    }
    .await
    {
        *l = None;
        anyhow::bail!("lost the link to the remoteagent daemon: {e}");
    }
    Ok(())
}

/// Keeps a link to the daemon, starting the daemon if needed, and forwards its pushes.
async fn daemon_loop(out: Out, link: Link) {
    let dir = session_dir();
    let name = session_name(&dir);
    let (hub, pid) = (is_hub(), parent_pid());
    let mut last_spawn: Option<std::time::Instant> = None;
    loop {
        if paths::is_off() {
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }
        let pipe = match ipc::connect() {
            Ok(p) => p,
            Err(_) => {
                if last_spawn.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
                    last_spawn = Some(std::time::Instant::now());
                    if let Err(e) = crate::setup::spawn_daemon() {
                        eprintln!("remoteagent: could not start the daemon: {e:#}");
                    }
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
        };
        let (r, w) = tokio::io::split(pipe);
        *link.lock().await = Some(w);
        let hello = Msg::Hello { name: name.clone(), dir: dir.to_string_lossy().to_string(), hub, pid };
        if to_daemon(&link, &hello).await.is_err() {
            continue;
        }
        let mut lines = BufReader::new(r).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            match ipc::decode(&line) {
                Some(Msg::Push { content, meta }) => {
                    write(&out, json!({"jsonrpc": "2.0", "method": "notifications/claude/channel", "params": {"content": content, "meta": meta}})).await;
                }
                Some(Msg::Verdict { id, allow }) => {
                    let behavior = if allow { "allow" } else { "deny" };
                    write(&out, json!({"jsonrpc": "2.0", "method": "notifications/claude/channel/permission", "params": {"request_id": id, "behavior": behavior}})).await;
                }
                _ => {}
            }
        }
        *link.lock().await = None;
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

fn tools() -> Value {
    let mut t = base_tools();
    if !is_hub() {
        t.as_array_mut().unwrap().push(json!({
            "name": "terminal_command",
            "description": "Type a Claude Code command (e.g. /clear, /compact, /model opus, /resume <session-id>) into this session's own terminal. It runs right after your current turn ends. Use the full command with its argument so no menu opens.",
            "inputSchema": {"type": "object", "properties": {"command": {"type": "string", "description": "The command, starting with /."}}, "required": ["command"]}
        }));
    }
    if is_hub() {
        // Its final answer is the reply.
        t.as_array_mut().unwrap().retain(|x| x["name"] != "reply");
        let extra = json!([
            {
                "name": "open_session",
                "description": "Open a Claude Code session (with --dangerously-skip-permissions) in an existing folder, in a new Warp tab on this PC (or a plain console window with terminal: console). remoteagent answers Claude Code's startup questions itself.",
                "inputSchema": {"type": "object", "properties": {
                    "path": {"type": "string", "description": "Absolute path of the project folder."},
                    "mode": {"type": "string", "enum": ["new", "continue", "resume"], "description": "new (default), continue (claude -c) or resume (claude -r <session_id>)."},
                    "session_id": {"type": "string", "description": "For mode resume."},
                    "terminal": {"type": "string", "enum": ["warp", "console"], "description": "warp (default), or console: a plain PowerShell-style window, for when Warp does not respond."}
                }, "required": ["path"]}
            },
            {
                "name": "close_session",
                "description": "Close an open Claude Code session by its name (or the start of it).",
                "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}
            },
            {
                "name": "list_sessions",
                "description": "List the open Claude Code sessions with their folders.",
                "inputSchema": {"type": "object", "properties": {}}
            },
            {
                "name": "session_command",
                "description": "Type a Claude Code command (e.g. /clear, /compact, /model opus, /resume <session-id>) into an open session's terminal, as if typed at the PC. Use the full command with its argument so no menu opens.",
                "inputSchema": {"type": "object", "properties": {
                    "name": {"type": "string", "description": "Session name, as in list_sessions."},
                    "command": {"type": "string", "description": "The command, starting with /."}
                }, "required": ["name", "command"]}
            },
            {
                "name": "session_screen",
                "description": "Read the end of an open session's terminal as text. If a menu is open (e.g. after /remote-control, /model, /config) it returns just the menu with its options.",
                "inputSchema": {"type": "object", "properties": {"name": {"type": "string", "description": "Session name, as in list_sessions."}}, "required": ["name"]}
            },
            {
                "name": "session_keys",
                "description": "Press keys in an open session's terminal, to drive a menu. Returns what the terminal shows next (the menu, or its end once the menu closed). A lone number picks that option as numbered by session_screen (remoteagent moves the cursor there and presses Enter).",
                "inputSchema": {"type": "object", "properties": {
                    "name": {"type": "string", "description": "Session name, as in list_sessions."},
                    "keys": {"type": "string", "description": "Space-separated: up, down, left, right, enter, esc, tab, space, backspace; or one number to pick that option. E.g. \"down down enter\", \"2\", \"esc\"."}
                }, "required": ["name", "keys"]}
            }
        ]);
        t.as_array_mut().unwrap().extend(extra.as_array().unwrap().iter().cloned());
    }
    t
}

fn base_tools() -> Value {
    json!([
        {
            "name": "reply",
            "description": "Send a message to the owner's phone (this session's chat).",
            "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}
        },
        {
            "name": "share_file",
            "description": "Send a local file to the owner's phone. Up to 8 MB it goes inside the chat (images show as photos); bigger files are uploaded to their Google Drive and the link is sent. Either way it opens later even with the PC off.",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string", "description": "Absolute path of the file."},
                "message": {"type": "string", "description": "Optional text sent with the link."}
            }, "required": ["path"]}
        }
    ])
}

async fn call(link: &Link, name: &str, args: &Value) -> anyhow::Result<String> {
    match name {
        "reply" => {
            let text = args["text"].as_str().unwrap_or_default().to_string();
            to_daemon(link, &Msg::Reply { text }).await?;
            Ok("sent".into())
        }
        "share_file" => {
            let path = PathBuf::from(args["path"].as_str().unwrap_or_default());
            let size = std::fs::metadata(&path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?.len();
            if size <= INLINE_MAX {
                let caption = args["message"].as_str().unwrap_or_default().to_string();
                let m = Msg::File { path: path.to_string_lossy().to_string(), caption };
                if is_hub() {
                    ask_daemon(m).await?;
                } else {
                    to_daemon(link, &m).await?;
                }
                return Ok("sent inside the chat".into());
            }
            let url = drive::share(&path).await?;
            let file = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let text = match args["message"].as_str() {
                Some(m) if !m.is_empty() => format!("{m}\n{file}: {url}"),
                _ => format!("{file}: {url}"),
            };
            if is_hub() {
                return Ok(format!("uploaded; include this link in your answer: {url}"));
            }
            to_daemon(link, &Msg::Reply { text }).await?;
            Ok(format!("uploaded and sent: {url}"))
        }
        "open_session" if is_hub() => {
            let path = PathBuf::from(args["path"].as_str().unwrap_or_default());
            let extra = crate::launch::mode_args(args["mode"].as_str().unwrap_or("new"), args["session_id"].as_str())?;
            let place = if args["terminal"].as_str() == Some("console") || !crate::launch::has_warp() {
                crate::launch::open_console(&path, &extra)?;
                "a console window"
            } else {
                crate::launch::open_tab(&path, &extra)?;
                "a Warp tab"
            };
            Ok(format!("Opening {place} in {}. remoteagent accepts Claude Code's startup questions itself; the session ({}) gets its own chat when it connects (usually within 30 s), or Claude Chat's room gets its screen if it has not connected in 2 minutes.", path.display(), session_name(&path)))
        }
        "close_session" if is_hub() => ask_daemon(Msg::Close { name: args["name"].as_str().unwrap_or_default().into() }).await,
        "list_sessions" if is_hub() => ask_daemon(Msg::Status).await,
        "session_command" if is_hub() => {
            let text = slash_arg(args["command"].as_str())?;
            ask_daemon(Msg::Type { name: args["name"].as_str().unwrap_or_default().into(), text }).await
        }
        "session_screen" if is_hub() => ask_daemon(Msg::Screen { name: args["name"].as_str().unwrap_or_default().into() }).await,
        "session_keys" if is_hub() => {
            let keys = args["keys"].as_str().unwrap_or_default().to_string();
            anyhow::ensure!(crate::launch::parse_keys(&keys).is_some(), "keys must be up, down, left, right, enter, esc, tab, space, backspace or numbers");
            ask_daemon(Msg::Keys { name: args["name"].as_str().unwrap_or_default().into(), keys }).await
        }
        "terminal_command" if !is_hub() => {
            let text = slash_arg(args["command"].as_str())?;
            let pid = parent_pid();
            anyhow::ensure!(pid != 0, "cannot find this session's claude process");
            // Typed now; Claude Code runs it once the current turn is over.
            tokio::task::spawn_blocking(move || crate::launch::spawn_type(pid, &text)).await??;
            // If it opens a menu, this session is stuck in it: the daemon sends the menu to the
            // phone and keeps the owner's answers out of the chat.
            to_daemon(link, &Msg::WatchMenu).await?;
            Ok("typed into this terminal; it runs when this turn ends. If it opens a menu, remoteagent sends the menu to the phone and the owner answers it there.".into())
        }
        _ => anyhow::bail!("unknown tool: {name}"),
    }
}

fn slash_arg(cmd: Option<&str>) -> anyhow::Result<String> {
    let c = cmd.unwrap_or_default().trim();
    anyhow::ensure!(c.starts_with('/') && !c.contains(['\r', '\n']), "the command must be one line starting with /");
    Ok(c.to_string())
}

/// One question to the daemon on a separate connection.
async fn ask_daemon(m: Msg) -> anyhow::Result<String> {
    match tokio::time::timeout(Duration::from_secs(10), ipc::oneshot(&m, true)).await {
        Ok(Ok(Some(Msg::Info { text }))) => Ok(text),
        _ => anyhow::bail!("the remoteagent daemon did not answer"),
    }
}

pub async fn run() -> anyhow::Result<()> {
    let out: Out = Arc::new(Mutex::new(tokio::io::stdout()));
    let link: Link = Default::default();
    if !is_hub() {
        tokio::spawn(daemon_loop(out.clone(), link.clone()));
    }

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let method = msg["method"].as_str().unwrap_or("").to_string();
        if method == "notifications/claude/channel/permission_request" {
            let p = &msg["params"];
            let s = |k: &str| p[k].as_str().unwrap_or_default().to_string();
            let m = Msg::Perm { id: s("request_id"), tool: s("tool_name"), desc: s("description"), preview: s("input_preview") };
            let _ = to_daemon(&link, &m).await;
            continue;
        }
        let Some(id) = msg.get("id").cloned() else { continue };
        if msg.get("method").is_none() {
            continue;
        }
        let (out, link) = (out.clone(), link.clone());
        tokio::spawn(async move {
            let mut reply = match method.as_str() {
                "initialize" => json!({"result": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": if is_hub() { json!({"tools": {}}) } else { json!({"tools": {}, "experimental": {"claude/channel": {}, "claude/channel/permission": {}}}) },
                    "serverInfo": {"name": "remoteagent", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": instructions(),
                }}),
                "ping" => json!({"result": {}}),
                "tools/list" => json!({"result": {"tools": tools()}}),
                "tools/call" => {
                    let p = &msg["params"];
                    match call(&link, p["name"].as_str().unwrap_or(""), &p["arguments"]).await {
                        Ok(t) => json!({"result": {"content": [{"type": "text", "text": t}]}}),
                        Err(e) => json!({"result": {"content": [{"type": "text", "text": format!("{e:#}")}], "isError": true}}),
                    }
                }
                _ => json!({"error": {"code": -32601, "message": "method not found"}}),
            };
            reply["jsonrpc"] = json!("2.0");
            reply["id"] = id;
            write(&out, reply).await;
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(session_name(std::path::Path::new(r"C:\Users\x\RemoteAgent")), "remoteagent");
        assert_eq!(session_name(std::path::Path::new(r"C:\x\Mi Proyecto!")), "mi-proyecto");
        assert_eq!(session_name(std::path::Path::new("")), "claude");
    }
}
