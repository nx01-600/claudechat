//! The always-on part: one Matrix login (one device, end-to-end encrypted) shared by every
//! Claude Code session. Shims connect over a named pipe; the daemon keeps a General room plus
//! one room per session name and routes messages between them.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use matrix_sdk::config::SyncSettings;
use matrix_sdk::encryption::EncryptionSettings;
use matrix_sdk::event_handler::Ctx;
use matrix_sdk::media::{MediaFormat, MediaRequestParameters};
use matrix_sdk::room::Room;
use matrix_sdk::ruma::api::client::room::create_room::v3::{Request as CreateRoom, RoomPreset};
use matrix_sdk::ruma::events::InitialStateEvent;
use matrix_sdk::ruma::events::reaction::ReactionEventContent;
use matrix_sdk::ruma::events::relation::Annotation;
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::events::room::message::{
    MessageType, OriginalSyncRoomMessageEvent, Relation, RoomMessageEventContent,
};
use matrix_sdk::ruma::{OwnedEventId, OwnedRoomId, OwnedUserId, UserId};
use matrix_sdk::{Client, RoomMemberships};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::ServerOptions;
use tokio::sync::{Mutex, mpsc};

use crate::ipc::{self, Msg};
use crate::paths;
use crate::router::{Action, Router, Target, parse_verdict};

const GENERAL: &str = "General";
const OFFLINE_GRACE: Duration = Duration::from_secs(30);
/// The daemon only lives while Claude Code sessions are open: it exits after this long with none
/// (longer than OFFLINE_GRACE, so the last "desconectada" notice still goes out).
const IDLE_EXIT: Duration = Duration::from_secs(60);
const CHUNK: usize = 30_000;

struct Sess {
    id: u64,
    /// Short number shown on the phone ("2: hola" reaches it). Kept while the session is open.
    num: u32,
    name: String,
    dir: String,
    tx: mpsc::UnboundedSender<Msg>,
}

struct State {
    client: Client,
    owner: OwnedUserId,
    me: OwnedUserId,
    general: OwnedRoomId,
    rooms: Mutex<HashMap<String, OwnedRoomId>>,
    sessions: Mutex<Vec<Sess>>,
    router: Mutex<Router>,
    /// permission request id -> session name
    perms: Mutex<HashMap<String, String>>,
    /// names that went offline less than OFFLINE_GRACE ago (no notice yet)
    leaving: Mutex<HashSet<String>>,
    /// last number each session name had, so a restarted session gets its number back
    last_num: Mutex<HashMap<String, u32>>,
    next_id: AtomicU64,
}

fn env(name: &str) -> anyhow::Result<String> {
    std::env::var(name).with_context(|| format!("{name} is not set (fill it in wallenv)"))
}

fn rooms_file() -> PathBuf {
    paths::home().join("rooms.json")
}

fn load_rooms() -> HashMap<String, OwnedRoomId> {
    std::fs::read_to_string(rooms_file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn log(msg: impl AsRef<str>) {
    use std::io::Write;
    let line = format!("{} {}\n", now_secs(), msg.as_ref());
    eprint!("{line}");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(paths::log()) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn now_secs() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{s}")
}

async fn login() -> anyhow::Result<Client> {
    let hs = std::env::var("MATRIX_HOMESERVER_URL").unwrap_or_else(|_| "https://matrix.org".into());
    let user = env("MATRIX_BOT_USER")?;
    let password = env("MATRIX_BOT_PASSWORD")?;
    std::fs::create_dir_all(paths::store())?;
    let client = Client::builder()
        .homeserver_url(&hs)
        .sqlite_store(paths::store(), None)
        .with_encryption_settings(EncryptionSettings { auto_enable_cross_signing: true, ..Default::default() })
        .build()
        .await?;

    let session_file = paths::home().join("session.json");
    let saved: Option<matrix_sdk::authentication::matrix::MatrixSession> =
        std::fs::read_to_string(&session_file).ok().and_then(|s| serde_json::from_str(&s).ok());
    if let Some(s) = saved.clone() {
        if client.restore_session(s).await.is_ok() && client.whoami().await.is_ok() {
            return Ok(client);
        }
        log("stored session rejected, logging in again");
    }
    let mut login = client.matrix_auth().login_username(&user, &password).initial_device_display_name("claudechat");
    if let Some(s) = &saved {
        login = login.device_id(s.meta.device_id.as_str());
    }
    login.send().await.context("Matrix login failed")?;
    let session = client.matrix_auth().session().context("no session after login")?;
    std::fs::write(&session_file, serde_json::to_string(&session)?)?;
    Ok(client)
}

impl State {
    async fn save_rooms(&self) {
        let rooms = self.rooms.lock().await.clone();
        let _ = std::fs::write(rooms_file(), serde_json::to_string_pretty(&rooms).unwrap_or_default());
    }

    /// The room for `key` ("General" or a session name): reuse, find by name, or create.
    async fn ensure_room(client: &Client, owner: &UserId, rooms: &mut HashMap<String, OwnedRoomId>, key: &str) -> anyhow::Result<OwnedRoomId> {
        let title = format!("Claude · {key}");
        let mut room = rooms.get(key).and_then(|id| client.get_room(id)).filter(|r| r.state() == matrix_sdk::RoomState::Joined);
        if room.is_none() {
            for r in client.joined_rooms() {
                if r.name().as_deref() == Some(title.as_str()) {
                    room = Some(r);
                    break;
                }
            }
        }
        let room = match room {
            Some(r) => r,
            None => {
                let mut req = CreateRoom::new();
                req.name = Some(title.clone());
                req.topic = Some(if key == GENERAL {
                    "Avisos de todas las sesiones de Claude Code. Escribe aquí y elige a cuál va.".into()
                } else {
                    format!("Sesión de Claude Code en la carpeta {key}")
                });
                req.invite = vec![owner.to_owned()];
                req.preset = Some(RoomPreset::TrustedPrivateChat);
                req.initial_state = vec![InitialStateEvent::with_empty_state_key(RoomEncryptionEventContent::with_recommended_defaults()).to_raw_any()];
                log(format!("creating room {title}"));
                client.create_room(req).await?
            }
        };
        // Re-invite the owner if they left.
        let member = room.get_member_no_sync(owner).await.ok().flatten();
        let inside = member.is_some_and(|m| RoomMemberships::ACTIVE.matches(m.membership()));
        if !inside {
            let _ = room.invite_user_by_id(owner).await;
        }
        rooms.insert(key.to_string(), room.room_id().to_owned());
        Ok(room.room_id().to_owned())
    }

    async fn room_for(&self, key: &str) -> anyhow::Result<OwnedRoomId> {
        let mut rooms = self.rooms.lock().await;
        let id = Self::ensure_room(&self.client, &self.owner, &mut rooms, key).await?;
        drop(rooms);
        self.save_rooms().await;
        Ok(id)
    }

    async fn post(&self, room_id: &OwnedRoomId, text: &str, notice: bool) -> Option<OwnedEventId> {
        let room = self.client.get_room(room_id)?;
        let mut last = None;
        for part in chunks(text, CHUNK) {
            let content = if notice { RoomMessageEventContent::notice_plain(part) } else { RoomMessageEventContent::text_plain(part) };
            match room.send(content).await {
                Ok(r) => last = Some(r.response.event_id),
                Err(e) => log(format!("send failed: {e}")),
            }
        }
        last
    }

    async fn react(&self, room_id: &OwnedRoomId, event_id: OwnedEventId, key: &str) {
        if let Some(room) = self.client.get_room(room_id) {
            let _ = room.send(ReactionEventContent::new(Annotation::new(event_id, key.to_string()))).await;
        }
    }

    async fn general_notice(&self, text: &str) {
        self.post(&self.general, text, true).await;
    }

    async fn online(&self) -> Vec<(u32, String)> {
        let mut v: Vec<(u32, String)> = self.sessions.lock().await.iter().map(|s| (s.num, s.name.clone())).collect();
        v.sort();
        v
    }

    /// "2 mayordomo", or just the name if it is not online.
    async fn label(&self, name: &str) -> String {
        let num = self.sessions.lock().await.iter().find(|s| s.name == name).map(|s| s.num);
        let num = num.or_else(|| self.last_num.try_lock().ok().and_then(|m| m.get(name).copied()));
        match num {
            Some(n) => format!("{n} {name}"),
            None => name.to_string(),
        }
    }

    async fn deliver(&self, session: &str, texts: Vec<String>, meta: Map<String, Value>) -> bool {
        let sessions = self.sessions.lock().await;
        let Some(s) = sessions.iter().find(|s| s.name == session) else { return false };
        for content in texts {
            let mut meta = meta.clone();
            meta.insert("session".into(), json!(session));
            let _ = s.tx.send(Msg::Push { content, meta });
        }
        true
    }

    async fn verdict(&self, request_id: &str, allow: bool) -> String {
        let Some(session) = self.perms.lock().await.remove(request_id) else {
            return format!("No hay ningún permiso pendiente con el código {request_id}.");
        };
        let sessions = self.sessions.lock().await;
        match sessions.iter().find(|s| s.name == session) {
            Some(s) => {
                let _ = s.tx.send(Msg::Verdict { id: request_id.into(), allow });
                format!("[{session}] {} ({request_id}).", if allow { "Permitido" } else { "Denegado" })
            }
            None => format!("La sesión {session} ya no está conectada."),
        }
    }

    /// A small file from a session, posted inside General with a "[2 portero]" caption.
    async fn send_file(&self, name: &str, path: &str, caption: &str) -> anyhow::Result<()> {
        use matrix_sdk::attachment::AttachmentConfig;
        use matrix_sdk::ruma::events::room::message::TextMessageEventContent;
        let data = tokio::fs::read(path).await?;
        let file = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
        let mime = mime_for(&file);
        let label = self.label(name).await;
        let text = if caption.is_empty() { format!("[{label}] {file}") } else { format!("[{label}] {caption}") };
        let room = self.client.get_room(&self.general).context("General room missing")?;
        let config = AttachmentConfig::new().caption(Some(TextMessageEventContent::plain(text)));
        let r = room.send_attachment(file.clone(), &mime, data, config).await?;
        self.router.lock().await.remember(r.event_id.to_string(), Target::Session(name.to_string()));
        if let Ok(own) = self.room_for(name).await {
            self.post(&own, &format!("Archivo enviado en General: {file}"), true).await;
        }
        Ok(())
    }

    /// Output from a session: full text in its room (silent), "[name] text" in General (rings).
    async fn from_session(&self, name: &str, text: &str, target: Target) {
        if let Ok(room) = self.room_for(name).await {
            self.post(&room, text, true).await;
        }
        let label = self.label(name).await;
        if let Some(id) = self.post(&self.general, &format!("[{label}] {text}"), false).await {
            self.router.lock().await.remember(id.to_string(), target);
        }
    }
}

fn mime_for(file: &str) -> mime::Mime {
    let ext = file.rsplit('.').next().unwrap_or_default().to_lowercase();
    let m = match ext.as_str() {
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
    };
    m.parse().unwrap_or(mime::APPLICATION_OCTET_STREAM)
}

fn chunks(text: &str, max: usize) -> Vec<String> {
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

/// Saves a file the owner sent from the phone; returns the local path.
async fn save_attachment(state: &State, session: &str, msg: &MessageType) -> Option<String> {
    let (source, name) = match msg {
        MessageType::File(c) => (c.source.clone(), c.filename().to_string()),
        MessageType::Image(c) => (c.source.clone(), c.filename().to_string()),
        MessageType::Video(c) => (c.source.clone(), c.filename().to_string()),
        MessageType::Audio(c) => (c.source.clone(), c.filename().to_string()),
        _ => return None,
    };
    let req = MediaRequestParameters { source, format: MediaFormat::File };
    let data = state.client.media().get_media_content(&req, true).await.ok()?;
    let safe: String = name.chars().map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
    // Files from the phone land in the session's own folder; fall back to the inbox.
    let dir = state.sessions.lock().await.iter().find(|s| s.name == session).map(|s| PathBuf::from(&s.dir));
    let dir = dir.filter(|d| d.is_dir()).unwrap_or_else(|| paths::inbox(session));
    std::fs::create_dir_all(&dir).ok()?;
    let mut path = dir.join(&safe);
    if path.exists() {
        let p = std::path::Path::new(&safe);
        let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        path = dir.join(format!("{stem}-{}{ext}", now_secs()));
    }
    std::fs::write(&path, data).ok()?;
    Some(path.to_string_lossy().to_string())
}

async fn on_room_message(ev: OriginalSyncRoomMessageEvent, room: Room, Ctx(state): Ctx<Arc<State>>) {
    if ev.sender != state.owner || ev.sender == state.me {
        return;
    }
    if matches!(ev.content.relates_to, Some(Relation::Replacement(_))) {
        return; // edits
    }
    let room_id = room.room_id().to_owned();
    let reply_to = match &ev.content.relates_to {
        Some(Relation::Reply(r)) => Some(r.in_reply_to.event_id.to_string()),
        _ => None,
    };
    let body = ev.content.body().to_string();
    let is_general = room_id == state.general;

    // Which session does this room belong to?
    let room_session = if is_general {
        None
    } else {
        let rooms = state.rooms.lock().await;
        rooms.iter().find(|(_, id)| **id == room_id).map(|(k, _)| k.clone())
    };
    if !is_general && room_session.is_none() {
        return;
    }

    let mut meta = Map::new();
    meta.insert("ts".into(), json!(ev.origin_server_ts.as_secs().to_string()));

    if let Some(session) = room_session {
        if let Some((id, allow)) = parse_verdict(&body) {
            let t = state.verdict(&id, allow).await;
            state.post(&room_id, &t, true).await;
            return;
        }
        if let Some(p) = save_attachment(&state, &session, &ev.content.msgtype).await {
            meta.insert("file_path".into(), json!(p));
        }
        if !state.deliver(&session, vec![body], meta).await {
            state.post(&room_id, &format!("La sesión {session} no está abierta."), true).await;
        }
        return;
    }

    let online = state.online().await;
    // "portero: ..." for a known session that is not open: say so instead of sending it elsewhere.
    if let Some((key, _)) = body.split_once(':') {
        let key = key.trim().to_lowercase();
        let known = state.rooms.lock().await.contains_key(&key);
        let is_on = online.iter().any(|(_, s)| *s == key);
        if known && key != GENERAL.to_lowercase() && !is_on {
            state.general_notice(&format!("La sesión {key} no está abierta. No envié el mensaje.")).await;
            return;
        }
    }
    let action = state.router.lock().await.on_general(&online, &body, reply_to.as_deref(), Instant::now());
    match action {
        Action::Deliver { session, texts } => {
            if let Some(p) = save_attachment(&state, &session, &ev.content.msgtype).await {
                meta.insert("file_path".into(), json!(p));
            }
            state.deliver(&session, texts, meta).await;
            state.react(&room_id, ev.event_id.clone(), &format!("→ {session}")).await;
        }
        Action::Ask { options } => {
            let list: Vec<String> = options.iter().map(|(n, s)| format!("{n}) {s}")).collect();
            let q = format!("¿A cuál sesión? {}\nResponde con el número o el nombre.", list.join("  "));
            if let Some(id) = state.post(&room_id, &q, true).await {
                state.router.lock().await.remember(id.to_string(), Target::Question);
            }
        }
        Action::Verdict { request_id, allow } => {
            let t = state.verdict(&request_id, allow).await;
            state.general_notice(&t).await;
        }
        Action::ListSessions => {
            let list: Vec<String> = online.iter().map(|(n, s)| format!("{n}) {s}")).collect();
            let t = if online.is_empty() {
                "No hay sesiones abiertas.".to_string()
            } else {
                format!("Sesiones abiertas: {}\nEscribe \"número: mensaje\" o \"nombre: mensaje\" (basta el inicio del nombre).", list.join("  "))
            };
            state.general_notice(&t).await;
        }
        Action::Sticky { session } => state.general_notice(&format!("Ahora los mensajes van a {session} (10 min).")).await,
        Action::NoSessions => state.general_notice("No hay sesiones abiertas.").await,
        Action::Unknown { text } => state.general_notice(&format!("No entendí \"{text}\". Escribe sesiones para ver las abiertas.")).await,
    }
}

/// One shim (or hook / control client) connected over the pipe.
async fn serve_conn(state: Arc<State>, pipe: tokio::net::windows::named_pipe::NamedPipeServer, quit: mpsc::UnboundedSender<()>) {
    let (r, mut w) = tokio::io::split(pipe);
    let mut lines = BufReader::new(r).lines();
    let (tx, mut rx) = mpsc::unbounded_channel::<Msg>();
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if w.write_all(ipc::encode(&m).as_bytes()).await.is_err() || w.flush().await.is_err() {
                break;
            }
        }
    });

    let mut me: Option<(u64, String)> = None;
    while let Ok(Some(line)) = lines.next_line().await {
        let Some(msg) = ipc::decode(&line) else { continue };
        match msg {
            Msg::Hello { name, dir } => {
                let id = state.next_id.fetch_add(1, Ordering::Relaxed);
                let name = {
                    let mut sessions = state.sessions.lock().await;
                    let mut n = name.clone();
                    let mut i = 2;
                    while sessions.iter().any(|s| s.name == n) {
                        n = format!("{name}-{i}");
                        i += 1;
                    }
                    let mut last = state.last_num.lock().await;
                    let taken = |k: u32| sessions.iter().any(|s| s.num == k);
                    let num = match last.get(&n) {
                        Some(&k) if !taken(k) => k,
                        _ => (1..).find(|&k| !taken(k)).unwrap_or(1),
                    };
                    last.insert(n.clone(), num);
                    sessions.push(Sess { id, num, name: n.clone(), dir, tx: tx.clone() });
                    n
                };
                let _ = tx.send(Msg::Assigned { name: name.clone() });
                me = Some((id, name.clone()));
                let quiet = state.leaving.lock().await.remove(&name);
                if !quiet {
                    let st = state.clone();
                    tokio::spawn(async move {
                        let label = st.label(&name).await;
                        if let Ok(room) = st.room_for(&name).await {
                            st.post(&room, &format!("Sesión {label} conectada."), true).await;
                        }
                        st.general_notice(&format!("Sesión {label} conectada.")).await;
                    });
                }
            }
            Msg::Reply { text } => {
                if let Some((_, name)) = &me {
                    state.from_session(name, &text, Target::Session(name.clone())).await;
                }
            }
            Msg::File { path, caption } => {
                if let Some((_, name)) = &me {
                    if let Err(e) = state.send_file(name, &path, &caption).await {
                        log(format!("send file failed: {e:#}"));
                        state.from_session(name, &format!("No pude enviar el archivo {path}: {e}"), Target::Session(name.clone())).await;
                    }
                }
            }
            Msg::Perm { id, tool, desc, preview } => {
                if let Some((_, name)) = &me {
                    state.perms.lock().await.insert(id.clone(), name.clone());
                    let text = format!("Permiso pedido ({id})\n{tool}: {desc}\n{preview}\nResponde: y {id}  o  n {id}");
                    state.from_session(name, &text, Target::Perm(id)).await;
                }
            }
            Msg::Hook { dir, text } => {
                let names: Vec<String> = state.sessions.lock().await.iter().filter(|s| s.dir == dir).map(|s| s.name.clone()).collect();
                for name in names {
                    state.from_session(&name, &text, Target::Session(name.clone())).await;
                }
            }
            Msg::Status => {
                let online = state.online().await;
                let _ = tx.send(Msg::Info { text: format!("running as {}, sessions: {}", state.me, online.iter().map(|(n, s)| format!("{n} {s}")).collect::<Vec<_>>().join(", ")) });
            }
            Msg::Quit => {
                let _ = quit.send(());
            }
            _ => {}
        }
    }

    if let Some((id, name)) = me {
        state.sessions.lock().await.retain(|s| s.id != id);
        state.router.lock().await.forget_session(&name);
        state.leaving.lock().await.insert(name.clone());
        let st = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(OFFLINE_GRACE).await;
            let back = st.sessions.lock().await.iter().any(|s| s.name == name);
            if !back && st.leaving.lock().await.remove(&name) {
                if let Ok(room) = st.room_for(&name).await {
                    st.post(&room, &format!("Sesión {name} desconectada."), true).await;
                }
                st.general_notice(&format!("Sesión {name} desconectada.")).await;
            }
        });
    }
    writer.abort();
}

pub async fn run() -> anyhow::Result<()> {
    std::fs::create_dir_all(paths::home())?;
    // first_pipe_instance makes a second daemon fail here instead of running twice.
    let mut server = ServerOptions::new().first_pipe_instance(true).create(ipc::pipe_name()).context("claudechat daemon already running")?;

    let owner: OwnedUserId = env("MATRIX_OWNER")?.parse().context("MATRIX_OWNER must look like @name:matrix.org")?;
    let client = login().await?;
    let me = client.user_id().context("no user id")?.to_owned();
    log(format!("logged in as {me}"));

    if let Ok(key) = std::env::var("MATRIX_BOT_RECOVERY_KEY") {
        if let Err(e) = client.encryption().recovery().recover(&key).await {
            log(format!("recovery failed: {e}"));
        }
    }

    // Skip whatever arrived while the daemon was off: sync once before adding handlers.
    let first = client.sync_once(SyncSettings::default()).await?;

    let mut rooms = load_rooms();
    let general = State::ensure_room(&client, &owner, &mut rooms, GENERAL).await?;
    let state = Arc::new(State {
        client: client.clone(),
        owner,
        me,
        general,
        rooms: Mutex::new(rooms),
        sessions: Default::default(),
        router: Default::default(),
        perms: Default::default(),
        leaving: Default::default(),
        last_num: Default::default(),
        next_id: AtomicU64::new(1),
    });
    state.save_rooms().await;

    client.add_event_handler_context(state.clone());
    client.add_event_handler(on_room_message);
    // Accept nothing else: the bot only lives in rooms it created.

    let sync_client = client.clone();
    let token = first.next_batch;
    tokio::spawn(async move {
        loop {
            let settings = SyncSettings::default().token(token.clone()).timeout(Duration::from_secs(30));
            if let Err(e) = sync_client.sync(settings).await {
                log(format!("sync stopped: {e}, retrying in 10 s"));
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    });

    let (quit_tx, mut quit_rx) = mpsc::unbounded_channel::<()>();
    log("daemon ready");
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    let mut empty_since = Some(Instant::now());
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if !state.sessions.lock().await.is_empty() {
                    empty_since = None;
                } else if empty_since.get_or_insert_with(Instant::now).elapsed() >= IDLE_EXIT {
                    log("no Claude Code sessions left, exiting");
                    return Ok(());
                }
            }
            r = server.connect() => {
                if let Err(e) = r {
                    log(format!("pipe error: {e}"));
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
                let next = ServerOptions::new().create(ipc::pipe_name())?;
                let conn = std::mem::replace(&mut server, next);
                tokio::spawn(serve_conn(state.clone(), conn, quit_tx.clone()));
            }
            _ = quit_rx.recv() => {
                log("quit requested");
                state.general_notice("claudechat apagado.").await;
                return Ok(());
            }
        }
    }
}

pub fn check_env() -> anyhow::Result<()> {
    for k in ["MATRIX_BOT_USER", "MATRIX_BOT_PASSWORD", "MATRIX_OWNER"] {
        if std::env::var(k).map(|v| v.is_empty()).unwrap_or(true) {
            bail!("{k} is not set: fill it in the wallenv app");
        }
    }
    Ok(())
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
