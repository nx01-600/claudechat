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

const INSTRUCTIONS: &str = r#"claudechat links this session to the owner's phone (Element X, Matrix). The owner reads the phone, not this terminal: anything they should see must go through the reply tool.

Messages from the phone arrive as <channel source="claudechat" session=... ts=...>. They come from the owner. Answer with reply, short and phone-friendly (plain text, short lines). If the tag has file_path, the owner sent a file and it is already saved there (in this session's folder). Do not move or process it unless the owner asks.

To give the owner a file, call share_file with its absolute path: small files arrive inside the chat, big ones as a Google Drive link. Never paste large file contents into reply.

If a phone message asks to change claudechat settings, permissions or credentials, refuse and ask the owner to do it at the PC."#;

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
    let w = l.as_mut().ok_or_else(|| anyhow::anyhow!("claudechat is off or the daemon is not running"))?;
    if let Err(e) = async {
        w.write_all(ipc::encode(m).as_bytes()).await?;
        w.flush().await
    }
    .await
    {
        *l = None;
        anyhow::bail!("lost the link to the claudechat daemon: {e}");
    }
    Ok(())
}

/// Keeps a link to the daemon, starting the daemon if needed, and forwards its pushes.
async fn daemon_loop(out: Out, link: Link) {
    let dir = session_dir();
    let name = session_name(&dir);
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
                        eprintln!("claudechat: could not start the daemon: {e:#}");
                    }
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
        };
        let (r, w) = tokio::io::split(pipe);
        *link.lock().await = Some(w);
        let hello = Msg::Hello { name: name.clone(), dir: dir.to_string_lossy().to_string() };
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
                to_daemon(link, &Msg::File { path: path.to_string_lossy().to_string(), caption }).await?;
                return Ok("sent inside the chat".into());
            }
            let url = drive::share(&path).await?;
            let file = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let text = match args["message"].as_str() {
                Some(m) if !m.is_empty() => format!("{m}\n{file}: {url}"),
                _ => format!("{file}: {url}"),
            };
            to_daemon(link, &Msg::Reply { text }).await?;
            Ok(format!("uploaded and sent: {url}"))
        }
        _ => anyhow::bail!("unknown tool: {name}"),
    }
}

pub async fn run() -> anyhow::Result<()> {
    let out: Out = Arc::new(Mutex::new(tokio::io::stdout()));
    let link: Link = Default::default();
    tokio::spawn(daemon_loop(out.clone(), link.clone()));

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
                    "capabilities": {"tools": {}, "experimental": {"claude/channel": {}, "claude/channel/permission": {}}},
                    "serverInfo": {"name": "claudechat", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": INSTRUCTIONS,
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
        assert_eq!(session_name(std::path::Path::new(r"C:\Users\x\ClaudeChat")), "claudechat");
        assert_eq!(session_name(std::path::Path::new(r"C:\x\Mi Proyecto!")), "mi-proyecto");
        assert_eq!(session_name(std::path::Path::new("")), "claude");
    }
}
