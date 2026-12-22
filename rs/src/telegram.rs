//! Telegram: a bot the owner talks to. Claude Chat is the bot's main chat; each session gets a
//! topic (thread) in it when the chat has topics (a private chat with topics enabled, or a forum
//! supergroup). Without topics everything shares the main chat: session messages start with
//! [name], and the owner answers a session by replying to one of its messages.
//!
//! Rooms are strings: "<chat>" (main chat), "<chat>/<thread>" (a topic), "<chat>#<name>" (no
//! topics: main chat, tagged). Only messages from TELEGRAM_OWNER_ID in TELEGRAM_CHAT_ID (default:
//! the owner's private chat with the bot) are read; sessions run with skipped permissions, so
//! nobody else may reach them.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Context, bail};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};

use crate::chat::{Attachment, Inbound, Kind, LAST_SYNC, Src, chunks, log, unix_now};
use crate::mcp::HUB;
use crate::paths;

/// sendMessage takes up to 4096 characters; bytes are a safe upper bound for characters.
const CHUNK: usize = 4000;
/// Bigger photos go as documents (sendPhoto takes up to 10 MB).
const PHOTO_MAX: u64 = 10 * 1024 * 1024;
/// Messages the bot sent, remembered for reply routing without topics.
const SENT_KEEP: usize = 500;

#[derive(Clone)]
pub struct Api {
    http: reqwest::Client,
    base: String,
    file_base: String,
}

impl Api {
    pub fn new(token: &str) -> Api {
        // TELEGRAM_API_URL points the bot at a test server.
        let root = paths::setting("TELEGRAM_API_URL").unwrap_or_else(|| "https://api.telegram.org".into());
        let root = root.trim_end_matches('/');
        Api {
            http: reqwest::Client::builder().timeout(Duration::from_secs(60)).build().unwrap_or_default(),
            base: format!("{root}/bot{token}"),
            file_base: format!("{root}/file/bot{token}"),
        }
    }

    /// One Bot API call. Err carries Telegram's description; `retry_after` comes back for 429.
    pub async fn call(&self, method: &str, body: Value) -> Result<Value, ApiError> {
        let r = self.http.post(format!("{}/{method}", self.base)).json(&body).send().await.map_err(|e| ApiError::net(e.without_url()))?;
        Self::parse(r).await
    }

    async fn parse(r: reqwest::Response) -> Result<Value, ApiError> {
        let v: Value = r.json().await.map_err(|e| ApiError::net(e.without_url()))?;
        if v["ok"].as_bool() == Some(true) {
            return Ok(v["result"].clone());
        }
        Err(ApiError {
            text: v["description"].as_str().unwrap_or("unknown error").to_string(),
            retry_after: v["parameters"]["retry_after"].as_u64(),
            network: false,
        })
    }

    async fn upload(&self, method: &str, field: &str, fields: Vec<(&str, String)>, name: String, data: Vec<u8>) -> Result<Value, ApiError> {
        let mut form = reqwest::multipart::Form::new();
        for (k, v) in fields {
            form = form.text(k.to_string(), v);
        }
        form = form.part(field.to_string(), reqwest::multipart::Part::bytes(data).file_name(name));
        let r = self.http.post(format!("{}/{method}", self.base)).multipart(form).send().await.map_err(|e| ApiError::net(e.without_url()))?;
        Self::parse(r).await
    }

    async fn get_file(&self, file_id: &str) -> anyhow::Result<Vec<u8>> {
        let f = self.call("getFile", json!({"file_id": file_id})).await?;
        let path = f["file_path"].as_str().context("Telegram gave no file path (files over 20 MB cannot be downloaded by bots)")?;
        let r = self.http.get(format!("{}/{path}", self.file_base)).send().await.map_err(|e| e.without_url())?;
        if !r.status().is_success() {
            bail!("download failed: {}", r.status());
        }
        Ok(r.bytes().await.map_err(|e| e.without_url())?.to_vec())
    }
}

#[derive(Debug)]
pub struct ApiError {
    pub text: String,
    pub retry_after: Option<u64>,
    pub network: bool,
}

impl ApiError {
    fn net(e: reqwest::Error) -> ApiError {
        ApiError { text: e.to_string(), retry_after: None, network: true }
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for ApiError {}

/// A room string split into (chat, thread, tag).
#[derive(Debug, PartialEq)]
pub struct Place {
    pub chat: i64,
    pub thread: Option<i64>,
    pub tag: Option<String>,
}

pub fn parse_room(room: &str) -> Option<Place> {
    if let Some((c, t)) = room.split_once('/') {
        return Some(Place { chat: c.parse().ok()?, thread: Some(t.parse().ok()?), tag: None });
    }
    if let Some((c, n)) = room.split_once('#') {
        return Some(Place { chat: c.parse().ok()?, thread: None, tag: Some(n.to_string()) });
    }
    Some(Place { chat: room.parse().ok()?, thread: None, tag: None })
}

pub struct Telegram {
    api: Api,
    chat: i64,
    me: String,
    /// Topics could not be created: sessions share the main chat, tagged.
    flat: Mutex<bool>,
    /// message id the bot sent -> room, for replies in the main chat (newest last).
    sent: Arc<Mutex<VecDeque<(i64, String)>>>,
    /// session name -> topic room, as handed out by `room`.
    topics: Mutex<Vec<(String, String)>>,
}

/// The owner's message as an Inbound, or None if it is not for us. `sent` maps the bot's own
/// messages to rooms (a reply to one of them in the main chat goes to that room).
pub fn to_inbound(update: &Value, owner: i64, chat: i64, sent: &VecDeque<(i64, String)>) -> Option<Inbound> {
    let m = &update["message"];
    if m["from"]["id"].as_i64() != Some(owner) || m["chat"]["id"].as_i64() != Some(chat) {
        return None;
    }
    // A reply outside topics carries the replied message's id as message_thread_id in some
    // clients; only is_topic_message makes it a topic.
    let thread = if m["is_topic_message"].as_bool() == Some(true) { m["message_thread_id"].as_i64() } else { None };
    let room = match thread {
        Some(t) => format!("{chat}/{t}"),
        None => {
            let replied = m["reply_to_message"]["message_id"].as_i64();
            replied.and_then(|r| sent.iter().rev().find(|(id, _)| *id == r).map(|(_, room)| room.clone())).unwrap_or_else(|| chat.to_string())
        }
    };
    let caption = m["caption"].as_str().unwrap_or_default().to_string();
    let id = m["message_id"].as_i64()?;
    let named = |f: &Value, fallback: &str| Attachment {
        name: f["file_name"].as_str().map(str::to_string).unwrap_or_else(|| fallback.to_string()),
        src: Src::Telegram(f["file_id"].as_str().unwrap_or_default().to_string()),
    };
    let (kind, body, file) = if let Some(t) = m["text"].as_str() {
        (Kind::Text, t.to_string(), None)
    } else if m["voice"].is_object() {
        (Kind::Voice, String::new(), Some(named(&m["voice"], &format!("voice-{id}.ogg"))))
    } else if m["video_note"].is_object() {
        (Kind::Voice, String::new(), Some(named(&m["video_note"], &format!("video-note-{id}.mp4"))))
    } else if let Some(p) = m["photo"].as_array().and_then(|a| a.last()) {
        // Sizes come smallest first: the last is the original.
        (Kind::File, caption, Some(named(p, &format!("photo-{id}.jpg"))))
    } else if let Some(f) = ["document", "audio", "video", "animation"].iter().map(|k| &m[*k]).find(|f| f.is_object()) {
        let file = named(f, &format!("file-{id}"));
        let body = if caption.is_empty() { file.name.clone() } else { caption };
        (Kind::File, body, Some(file))
    } else {
        return None;
    };
    // In a topic every message points at the topic's first (service) message: not a reply.
    let r = &m["reply_to_message"];
    let real_reply = r.is_object() && r["forum_topic_created"].is_null() && r["message_id"].as_i64() != thread;
    let reply_to = real_reply
        .then(|| m["quote"]["text"].as_str().or(r["text"].as_str()).or(r["caption"].as_str()).map(str::to_string))
        .flatten();
    Some(Inbound { room, id: format!("{chat}:{id}"), ts: m["date"].as_u64().unwrap_or(0), body, kind, file, reply_to })
}

/// A button the owner tapped: its data arrives like a typed message in that message's room.
pub fn tapped(update: &Value, owner: i64, chat: i64, sent: &VecDeque<(i64, String)>) -> Option<Inbound> {
    let q = &update["callback_query"];
    let m = &q["message"];
    if q["from"]["id"].as_i64() != Some(owner) || m["chat"]["id"].as_i64() != Some(chat) {
        return None;
    }
    let mid = m["message_id"].as_i64();
    let room = sent.iter().rev().find(|(id, _)| Some(*id) == mid).map(|(_, r)| r.clone()).or_else(|| {
        let t = if m["is_topic_message"].as_bool() == Some(true) { m["message_thread_id"].as_i64() } else { None };
        Some(t.map_or_else(|| chat.to_string(), |t| format!("{chat}/{t}")))
    })?;
    Some(Inbound { room, id: format!("cb:{}", q["id"].as_str()?), ts: unix_now(), body: q["data"].as_str()?.to_string(), kind: Kind::Text, file: None, reply_to: None })
}

impl Telegram {
    pub async fn connect(tx: mpsc::UnboundedSender<Inbound>) -> anyhow::Result<Telegram> {
        let token = paths::setting("TELEGRAM_BOT_TOKEN").context("TELEGRAM_BOT_TOKEN is not set: run `remoteagent setup`")?;
        let owner: i64 = paths::setting("TELEGRAM_OWNER_ID").context("TELEGRAM_OWNER_ID is not set: run `remoteagent setup`")?.parse().context("TELEGRAM_OWNER_ID must be a number")?;
        let chat: i64 = match paths::setting("TELEGRAM_CHAT_ID") {
            Some(c) => c.parse().context("TELEGRAM_CHAT_ID must be a number")?,
            None => owner,
        };
        let api = Api::new(&token);
        let bot = api.call("getMe", json!({})).await.map_err(|e| anyhow::anyhow!("Telegram rejected the bot token: {e}"))?;
        let me = format!("@{}", bot["username"].as_str().unwrap_or("bot"));
        log(format!("logged in to Telegram as {me}"));
        if chat == owner {
            // Topics in the private chat (one per session). Harmless if already on or refused.
            if let Err(e) = api.call("setMySettings", json!({"has_topics_enabled": true})).await {
                log(format!("could not turn on topics for the private chat: {e}"));
            }
        }
        // A webhook blocks getUpdates.
        let _ = api.call("deleteWebhook", json!({})).await;
        // Skip whatever arrived while the daemon was off: offset -1 keeps only the last update,
        // and starting after it confirms that one too.
        let mut offset = match api.call("getUpdates", json!({"offset": -1, "timeout": 0})).await {
            Ok(v) => v.as_array().and_then(|a| a.last()).and_then(|u| u["update_id"].as_i64()).map_or(0, |id| id + 1),
            Err(e) => bail!("Telegram getUpdates failed: {e}"),
        };
        let sent: Arc<Mutex<VecDeque<(i64, String)>>> = Default::default();
        let (poll_api, poll_sent) = (api.clone(), sent.clone());
        tokio::spawn(async move {
            let mut down = false;
            loop {
                let r = poll_api.call("getUpdates", json!({"offset": offset, "timeout": 30, "allowed_updates": ["message", "callback_query"]})).await;
                LAST_SYNC.store(unix_now(), Ordering::Relaxed);
                match r {
                    Ok(v) => {
                        if std::mem::take(&mut down) {
                            log("Telegram polling back");
                        }
                        for u in v.as_array().into_iter().flatten() {
                            if let Some(id) = u["update_id"].as_i64() {
                                offset = offset.max(id + 1);
                            }
                            if let Some(q) = u["callback_query"]["id"].as_str() {
                                // Stops the button's spinner on the phone.
                                let _ = poll_api.call("answerCallbackQuery", json!({"callback_query_id": q})).await;
                            }
                            let sent = poll_sent.lock().await;
                            if let Some(m) = to_inbound(u, owner, chat, &sent).or_else(|| tapped(u, owner, chat, &sent)) {
                                let _ = tx.send(m);
                            }
                        }
                    }
                    Err(e) => {
                        down = true;
                        log(format!("Telegram polling failed: {e}, retrying in 10 s"));
                        tokio::time::sleep(Duration::from_secs(e.retry_after.unwrap_or(10).max(1))).await;
                    }
                }
            }
        });
        Ok(Telegram { api, chat, me, flat: Mutex::new(false), sent, topics: Default::default() })
    }

    pub fn me(&self) -> String {
        self.me.clone()
    }

    pub async fn room(&self, key: &str, known: Option<&str>) -> anyhow::Result<String> {
        if key == HUB {
            return Ok(self.chat.to_string());
        }
        if let Some(k) = known.filter(|k| parse_room(k).is_some_and(|p| p.chat == self.chat)) {
            self.note_topic(key, k).await;
            return Ok(k.to_string());
        }
        if !*self.flat.lock().await {
            match self.api.call("createForumTopic", json!({"chat_id": self.chat, "name": crate::chat::title(key)})).await {
                Ok(t) => {
                    if let Some(id) = t["message_thread_id"].as_i64() {
                        log(format!("created topic {} ({id})", crate::chat::title(key)));
                        let room = format!("{}/{id}", self.chat);
                        self.note_topic(key, &room).await;
                        return Ok(room);
                    }
                }
                Err(e) if e.network => return Err(e.into()),
                Err(e) => {
                    log(format!("no topics in this chat ({e}): sessions share the main chat"));
                    *self.flat.lock().await = true;
                }
            }
        }
        Ok(format!("{}#{key}", self.chat))
    }

    async fn note_topic(&self, key: &str, room: &str) {
        let mut t = self.topics.lock().await;
        t.retain(|(k, _)| k != key);
        t.push((key.to_string(), room.to_string()));
    }

    /// One message with retries for network trouble and rate limits.
    async fn send(&self, method: &str, body: Value) -> Result<Option<i64>, ApiError> {
        let mut attempt = 0;
        loop {
            match self.api.call(method, body.clone()).await {
                Ok(m) => return Ok(m["message_id"].as_i64()),
                Err(e) if attempt < 3 && (e.network || e.retry_after.is_some()) => {
                    let wait = e.retry_after.unwrap_or([5, 15, 40][attempt]);
                    log(format!("send failed, retrying in {wait} s: {e}"));
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                    attempt += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// The session a topic belongs to, from its title (for tagging fallbacks).
    async fn rooms_name(&self, room: &str) -> String {
        self.topics.lock().await.iter().find(|(_, r)| r == room).map(|(k, _)| k.clone()).unwrap_or_else(|| "sesión".into())
    }

    async fn remember(&self, id: Option<i64>, room: &str) {
        if let Some(id) = id {
            let mut sent = self.sent.lock().await;
            if sent.len() >= SENT_KEEP {
                sent.pop_front();
            }
            sent.push_back((id, room.to_string()));
        }
    }

    pub async fn post(&self, room: &str, text: &str, notice: bool) {
        let Some(p) = parse_room(room) else { return };
        let rows = crate::chat::buttons(text);
        let text = match &p.tag {
            Some(name) => format!("[{name}] {text}"),
            None => text.to_string(),
        };
        let parts = chunks(&text, CHUNK);
        let last = parts.len().saturating_sub(1);
        for (i, part) in parts.into_iter().enumerate() {
            let mut body = json!({"chat_id": p.chat, "text": part, "disable_notification": notice});
            if let Some(t) = p.thread {
                body["message_thread_id"] = json!(t);
            }
            if i == last && !rows.is_empty() {
                let kb: Vec<Vec<Value>> = rows.iter().map(|r| r.iter().map(|(l, d)| json!({"text": l, "callback_data": d})).collect()).collect();
                body["reply_markup"] = json!({"inline_keyboard": kb});
            }
            let id = match self.send("sendMessage", body.clone()).await {
                Ok(id) => id,
                // The topic is gone or closed: the main chat, tagged, rather than nothing.
                Err(e) if p.thread.is_some() && !e.network => {
                    log(format!("topic send failed ({e}), using the main chat"));
                    let tag = self.rooms_name(room).await;
                    body.as_object_mut().map(|o| o.remove("message_thread_id"));
                    body["text"] = json!(format!("[{tag}] {}", body["text"].as_str().unwrap_or_default()));
                    self.send("sendMessage", body).await.unwrap_or_else(|e| {
                        log(format!("send failed, message lost: {e}"));
                        None
                    })
                }
                Err(e) => {
                    log(format!("send failed, message lost: {e}"));
                    None
                }
            };
            self.remember(id, room).await;
        }
    }

    pub async fn send_file(&self, room: &str, path: &str, caption: &str) -> anyhow::Result<()> {
        let p = parse_room(room).context("bad room")?;
        let data = tokio::fs::read(path).await?;
        let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
        let caption = match &p.tag {
            Some(n) => format!("[{n}] {caption}"),
            None => caption.to_string(),
        };
        let mut fields = vec![("chat_id", p.chat.to_string())];
        if let Some(t) = p.thread {
            fields.push(("message_thread_id", t.to_string()));
        }
        if !caption.trim().is_empty() {
            fields.push(("caption", caption.chars().take(1000).collect()));
        }
        let photo = crate::chat::mime_for(&name).starts_with("image/") && !name.to_lowercase().ends_with(".gif") && (data.len() as u64) < PHOTO_MAX;
        let (method, field) = if photo { ("sendPhoto", "photo") } else { ("sendDocument", "document") };
        let m = self.api.upload(method, field, fields, name, data).await?;
        self.remember(m["message_id"].as_i64(), room).await;
        Ok(())
    }

    pub async fn download(&self, a: &Attachment) -> anyhow::Result<Vec<u8>> {
        let Src::Telegram(id) = &a.src else { bail!("not a Telegram file") };
        self.api.get_file(id).await
    }
}

/// `remoteagent setup` for Telegram: check the token, then wait for the owner's first message to
/// learn their id. Returns (bot username, owner id, owner's name).
pub async fn discover_owner(token: &str) -> anyhow::Result<(String, i64, String)> {
    let api = Api::new(token);
    let bot = api.call("getMe", json!({})).await.map_err(|e| anyhow::anyhow!("Telegram rejected the token: {e}"))?;
    let user = bot["username"].as_str().unwrap_or_default().to_string();
    let _ = api.call("deleteWebhook", json!({})).await;
    println!("\nOpen https://t.me/{user} on your phone and send it any message (e.g. /start). Waiting up to 5 minutes...");
    let mut offset = 0i64;
    let until = std::time::Instant::now() + Duration::from_secs(300);
    while std::time::Instant::now() < until {
        let v = api.call("getUpdates", json!({"offset": offset, "timeout": 20, "allowed_updates": ["message"]})).await?;
        for u in v.as_array().into_iter().flatten() {
            offset = offset.max(u["update_id"].as_i64().unwrap_or(0) + 1);
            let m = &u["message"];
            if m["chat"]["type"].as_str() == Some("private") {
                if let Some(id) = m["from"]["id"].as_i64() {
                    // Confirm it, so the daemon does not see it as new.
                    let _ = api.call("getUpdates", json!({"offset": offset, "timeout": 0})).await;
                    let f = &m["from"];
                    let name = format!("{} {} @{}", f["first_name"].as_str().unwrap_or(""), f["last_name"].as_str().unwrap_or(""), f["username"].as_str().unwrap_or("-"));
                    return Ok((user, id, name.split_whitespace().collect::<Vec<_>>().join(" ")));
                }
            }
        }
    }
    bail!("no message reached the bot in 5 minutes")
}

/// Greets the owner once setup is done.
pub async fn hello(token: &str, owner: i64) -> anyhow::Result<()> {
    Api::new(token).call("sendMessage", json!({"chat_id": owner, "text": "remoteagent conectado. Este chat es Claude Chat: pídele abrir, cerrar o listar sesiones de Claude Code. Cada sesión tendrá su propio tema. Escribe !ayuda para ver los comandos."})).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upd(m: Value) -> Value {
        json!({"update_id": 1, "message": m})
    }

    #[test]
    fn button_taps() {
        let mut sent = VecDeque::new();
        sent.push_back((100, "42/7".to_string()));
        let u = json!({"update_id": 2, "callback_query": {"id": "q1", "from": {"id": 42}, "data": "2", "message": {"message_id": 100, "chat": {"id": 42}}}});
        let i = tapped(&u, 42, 42, &sent).unwrap();
        assert_eq!((i.room.as_str(), i.body.as_str(), i.kind), ("42/7", "2", Kind::Text));
        let stranger = json!({"update_id": 3, "callback_query": {"id": "q2", "from": {"id": 9}, "data": "y abcde", "message": {"message_id": 100, "chat": {"id": 42}}}});
        assert!(tapped(&stranger, 42, 42, &sent).is_none());
    }

    #[test]
    fn rooms_round_trip() {
        assert_eq!(parse_room("123"), Some(Place { chat: 123, thread: None, tag: None }));
        assert_eq!(parse_room("-100/7"), Some(Place { chat: -100, thread: Some(7), tag: None }));
        assert_eq!(parse_room("5#okun"), Some(Place { chat: 5, thread: None, tag: Some("okun".into()) }));
        assert_eq!(parse_room("x"), None);
    }

    #[test]
    fn only_the_owner_in_the_chat() {
        let none = VecDeque::new();
        let m = json!({"message_id": 9, "date": 1, "from": {"id": 42}, "chat": {"id": 42}, "text": "hola"});
        let i = to_inbound(&upd(m.clone()), 42, 42, &none).unwrap();
        assert_eq!((i.room.as_str(), i.body.as_str(), i.kind, i.id.as_str()), ("42", "hola", Kind::Text, "42:9"));
        assert!(to_inbound(&upd(m.clone()), 43, 42, &none).is_none(), "someone else");
        let mut other_chat = m.clone();
        other_chat["chat"]["id"] = json!(-100);
        assert!(to_inbound(&upd(other_chat), 42, 42, &none).is_none(), "another chat");
    }

    #[test]
    fn topics_replies_and_media() {
        let mut sent = VecDeque::new();
        sent.push_back((100, "42#okun".to_string()));
        let base = json!({"message_id": 9, "date": 1, "from": {"id": 42}, "chat": {"id": 42}});
        let mut t = base.clone();
        t["text"] = json!("x");
        t["is_topic_message"] = json!(true);
        t["message_thread_id"] = json!(7);
        assert_eq!(to_inbound(&upd(t), 42, 42, &sent).unwrap().room, "42/7");
        let mut r = base.clone();
        r["text"] = json!("x");
        r["reply_to_message"] = json!({"message_id": 100});
        r["message_thread_id"] = json!(100);
        assert_eq!(to_inbound(&upd(r), 42, 42, &sent).unwrap().room, "42#okun", "reply routes to the session");
        let mut q = base.clone();
        q["text"] = json!("sí");
        q["reply_to_message"] = json!({"message_id": 5, "text": "¿lo borro?"});
        assert_eq!(to_inbound(&upd(q), 42, 42, &sent).unwrap().reply_to.as_deref(), Some("¿lo borro?"));
        let mut root = base.clone();
        root["text"] = json!("x");
        root["is_topic_message"] = json!(true);
        root["message_thread_id"] = json!(7);
        root["reply_to_message"] = json!({"message_id": 7, "forum_topic_created": {"name": "t"}});
        assert_eq!(to_inbound(&upd(root), 42, 42, &sent).unwrap().reply_to, None, "topic root is not a reply");
        let mut v = base.clone();
        v["voice"] = json!({"file_id": "F", "duration": 3});
        let i = to_inbound(&upd(v), 42, 42, &sent).unwrap();
        assert_eq!(i.kind, Kind::Voice);
        assert_eq!(i.file.unwrap().name, "voice-9.ogg");
        let mut p = base.clone();
        p["photo"] = json!([{"file_id": "small"}, {"file_id": "big"}]);
        p["caption"] = json!("mira");
        let i = to_inbound(&upd(p), 42, 42, &sent).unwrap();
        assert_eq!((i.kind, i.body.as_str()), (Kind::File, "mira"));
        assert!(matches!(i.file.unwrap().src, Src::Telegram(ref id) if id == "big"));
        let mut d = base.clone();
        d["document"] = json!({"file_id": "D", "file_name": "a.pdf"});
        assert_eq!(to_inbound(&upd(d), 42, 42, &sent).unwrap().body, "a.pdf");
        let mut s = base;
        s["sticker"] = json!({"file_id": "S"});
        assert!(to_inbound(&upd(s), 42, 42, &sent).is_none());
    }
}
