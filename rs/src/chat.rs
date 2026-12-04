//! The chat app on the phone: Telegram (a bot) or Matrix (Element X). The daemon only sees rooms
//! as strings and the owner's messages as `Inbound`, whatever the app.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;

use tokio::sync::mpsc;

use crate::mcp::HUB;
use crate::paths;

/// Unix seconds of the receive loop's last sign of life (a long poll returns at least every 30 s).
pub static LAST_SYNC: AtomicU64 = AtomicU64::new(0);

pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn log(msg: impl AsRef<str>) {
    use std::io::Write;
    let line = format!("{} {}\n", unix_now(), msg.as_ref());
    eprint!("{line}");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(paths::log()) {
        let _ = f.write_all(line.as_bytes());
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Text,
    /// A voice note: transcribed on the PC.
    Voice,
    /// A file, photo or video: saved where the session works.
    File,
    /// Anything else with a text body (emotes, locations...): delivered as text, no commands.
    Other,
}

#[derive(Debug, Clone)]
pub enum Src {
    Matrix(matrix_sdk::ruma::events::room::MediaSource),
    Telegram(String),
}

#[derive(Debug, Clone)]
pub struct Attachment {
    pub name: String,
    pub src: Src,
}

/// A message from the owner.
#[derive(Debug, Clone)]
pub struct Inbound {
    pub room: String,
    /// Unique per message, so a replay is skipped.
    pub id: String,
    pub ts: u64,
    pub body: String,
    pub kind: Kind,
    pub file: Option<Attachment>,
}

/// "telegram" or "matrix": CLAUDECHAT_TRANSPORT, else Telegram when its bot token is set.
pub fn transport() -> String {
    match paths::setting("CLAUDECHAT_TRANSPORT") {
        Some(t) => t.to_lowercase(),
        None if paths::setting("TELEGRAM_BOT_TOKEN").is_some() => "telegram".into(),
        None => "matrix".into(),
    }
}

pub fn required_settings(transport: &str) -> &'static [&'static str] {
    if transport == "telegram" { &["TELEGRAM_BOT_TOKEN", "TELEGRAM_OWNER_ID"] } else { &["MATRIX_BOT_USER", "MATRIX_BOT_PASSWORD", "MATRIX_OWNER"] }
}

/// Rooms are keyed by session name; the hub's room is "Claude Chat".
pub const HUB_TITLE: &str = "Claude Chat";

pub fn title(key: &str) -> String {
    if key == HUB { HUB_TITLE.to_string() } else { format!("Claude · {key}") }
}

pub fn topic(key: &str) -> String {
    if key == HUB { "Claude Code en general: preguntas rápidas, abrir y cerrar sesiones.".into() } else { format!("Sesión de Claude Code en la carpeta {key}") }
}

/// Session name -> room, one file per chat app (their room ids mean nothing to each other).
pub fn rooms_file(transport: &str) -> PathBuf {
    paths::home().join(if transport == "telegram" { "rooms-telegram.json" } else { "rooms.json" })
}

pub fn chunks(text: &str, max: usize) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    for line in text.split_inclusive('\n') {
        if cur.len() + line.len() > max && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        cur.push_str(line);
        while cur.len() > max {
            let cut = (0..=max).rev().find(|&i| cur.is_char_boundary(i)).unwrap_or(0);
            out.push(cur[..cut].to_string());
            cur = cur[cut..].to_string();
        }
    }
    if !cur.is_empty() || out.is_empty() {
        out.push(cur);
    }
    out
}

pub enum Chat {
    Matrix(crate::matrix::Matrix),
    Telegram(crate::telegram::Telegram),
}

impl Chat {
    /// Log in and start receiving: the owner's messages go to `tx`. `rooms` is the saved map
    /// (an app may fix up old entries).
    pub async fn connect(transport: &str, rooms: &mut HashMap<String, String>, tx: mpsc::UnboundedSender<Inbound>) -> anyhow::Result<Chat> {
        Ok(if transport == "telegram" {
            Chat::Telegram(crate::telegram::Telegram::connect(tx).await?)
        } else {
            Chat::Matrix(crate::matrix::Matrix::connect(rooms, tx).await?)
        })
    }

    /// Who the daemon is in the app (for `claudechat status`).
    pub fn me(&self) -> String {
        match self {
            Chat::Matrix(m) => m.me(),
            Chat::Telegram(t) => t.me(),
        }
    }

    /// The room for a session (HUB = Claude Chat): `known` if still usable, else found or created.
    pub async fn room(&self, key: &str, known: Option<&str>) -> anyhow::Result<String> {
        match self {
            Chat::Matrix(m) => m.room(key, known).await,
            Chat::Telegram(t) => t.room(key, known).await,
        }
    }

    /// Text into a room. A notice does not ring the phone.
    pub async fn post(&self, room: &str, text: &str, notice: bool) {
        match self {
            Chat::Matrix(m) => m.post(room, text, notice).await,
            Chat::Telegram(t) => t.post(room, text, notice).await,
        }
    }

    pub async fn send_file(&self, room: &str, path: &str, caption: &str) -> anyhow::Result<()> {
        match self {
            Chat::Matrix(m) => m.send_file(room, path, caption).await,
            Chat::Telegram(t) => t.send_file(room, path, caption).await,
        }
    }

    pub async fn download(&self, a: &Attachment) -> anyhow::Result<Vec<u8>> {
        match self {
            Chat::Matrix(m) => m.download(a).await,
            Chat::Telegram(t) => t.download(a).await,
        }
    }
}

pub fn mime_for(file: &str) -> &'static str {
    let ext = file.rsplit('.').next().unwrap_or_default().to_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" | "md" | "log" | "csv" => "text/plain",
        "json" => "application/json",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::chunks;

    #[test]
    fn chunking() {
        assert_eq!(chunks("hola", 10), vec!["hola"]);
        let parts = chunks("aaaa\nbbbb\ncccc\n", 10);
        assert_eq!(parts.concat(), "aaaa\nbbbb\ncccc\n");
        assert!(parts.iter().all(|p| p.len() <= 10));
        let long = "ñ".repeat(20);
        assert!(chunks(&long, 7).iter().all(|p| p.len() <= 7));
    }
}
