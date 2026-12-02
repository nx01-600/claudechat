//! The always-on part: one Matrix login (one device, end-to-end encrypted) shared by every
//! Claude Code session. Shims connect over a named pipe. The daemon keeps the "Claude Chat" room,
//! which belongs to the hub session (general questions, opening and closing sessions), plus one
//! room per session. Each session talks only in its own room.

use std::collections::{HashMap, HashSet, VecDeque};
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
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::events::room::message::{MessageType, OriginalSyncRoomMessageEvent, Relation, RoomMessageEventContent};
use matrix_sdk::ruma::{OwnedEventId, OwnedRoomId, OwnedUserId, UserId};
use matrix_sdk::{Client, RoomMemberships};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::ServerOptions;
use tokio::sync::{Mutex, mpsc};

use crate::ipc::{self, Msg};
use crate::mcp::HUB;
use crate::paths;
use crate::router::{MenuRoute, hub_switch, parse_verdict};
use crate::stt::Stt;

/// Rooms are keyed by session name; the hub's room is titled this instead of "Claude · <name>".
const HUB_TITLE: &str = "Claude Chat";
/// Key the hub room had before it was renamed.
const OLD_GENERAL: &str = "General";
/// A voice message is kept this long (in case the owner asks to save it), then deleted.
const AUDIO_KEEP: Duration = Duration::from_secs(10 * 60);
const OFFLINE_GRACE: Duration = Duration::from_secs(30);
/// The daemon only lives while Claude Code sessions are open: it exits after this long with none
/// (longer than OFFLINE_GRACE, so the last "desconectada" notice still goes out).
const IDLE_EXIT: Duration = Duration::from_secs(60);
const CHUNK: usize = 30_000;
/// With the sync loop silent for this long (no success, no error) the daemon exits and the tray
/// starts a fresh one within 15 s: covers a sync stuck behind a hung handler. A network outage
/// keeps failing and retrying, so it never trips this.
const SYNC_STALL: Duration = Duration::from_secs(10 * 60);
/// Unix seconds of the sync loop's last sign of life (a long poll returns at least every 30 s).
static LAST_SYNC: AtomicU64 = AtomicU64::new(0);
/// Set when a sync fails, so the log shows when it came back.
static SYNC_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
/// After a menu was last seen in a session, how long a message made only of menu keys ("2",
/// "enter", "ab") is held back from Claude even if no menu is open: it was meant for the menu
/// (typed ahead, or late), and delivering it later would look like the owner wrote it.
const MENU_GRACE: Duration = Duration::from_secs(2 * 60);

struct Sess {
    id: u64,
    name: String,
    dir: String,
    /// The claude process, so the hub can close the session (0 = unknown).
    pid: u32,
    tx: mpsc::UnboundedSender<Msg>,
}

struct State {
    client: Client,
    owner: OwnedUserId,
    me: OwnedUserId,
    hub_room: OwnedRoomId,
    rooms: Mutex<HashMap<String, OwnedRoomId>>,
    sessions: Mutex<Vec<Sess>>,
    /// permission request id -> session name
    perms: Mutex<HashMap<String, String>>,
    /// names that went offline less than OFFLINE_GRACE ago (no notice yet)
    leaving: Mutex<HashSet<String>>,
    /// Sessions being started by `claudechat start`: dir -> (name, question on screen or "", link)
    launches: Mutex<HashMap<String, (String, String, mpsc::UnboundedSender<Msg>)>>,
    stt: Stt,
    hub: crate::hub::Hub,
    next_id: AtomicU64,
    /// session name -> when a menu was last shown, or expected, there (see MENU_GRACE)
    menus: Mutex<HashMap<String, Instant>>,
    /// One menu answer at a time, so quick messages are pressed in order.
    menu_turn: Mutex<()>,
    /// The owner's latest events, so none is handled twice.
    seen: Mutex<VecDeque<OwnedEventId>>,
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

/// An open Claude Code session, as the hub sees it.
struct Open {
    name: String,
    dir: String,
    pid: u32,
    /// Linked to the phone (has its own chat).
    phone: bool,
}

/// (pid, folder) of the interactive sessions in ~/.claude/sessions/<pid>.json (Claude Code's own
/// list of running sessions).
fn claude_sessions() -> Vec<(u32, String)> {
    let dir = dirs::home_dir().unwrap_or_default().join(".claude").join("sessions");
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.path().extension().is_none_or(|x| x != "json") {
            continue;
        }
        let Some(v) = std::fs::read_to_string(e.path()).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { continue };
        // Terminal sessions only: headless ones (claude-mem observers, the hub) are "sdk-cli".
        if v["kind"].as_str().is_some_and(|k| k != "interactive") || v["entrypoint"].as_str().is_some_and(|e| e != "cli") {
            continue;
        }
        if let (Some(pid), Some(cwd)) = (v["pid"].as_u64(), v["cwd"].as_str()) {
            if alive(pid as u32) {
                out.push((pid as u32, cwd.to_string()));
            }
        }
    }
    out
}

/// A crashed session can leave its file behind.
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32;
        CloseHandle(h);
        ok
    }
}

/// The tray holds this named mutex while it runs.
fn tray_alive() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    let name: Vec<u16> = "Local\\claudechat-tray\0".encode_utf16().collect();
    unsafe {
        let h = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr());
        if h.is_null() {
            return false;
        }
        CloseHandle(h);
        true
    }
}

fn title(key: &str) -> String {
    if key == HUB { HUB_TITLE.to_string() } else { format!("Claude · {key}") }
}

impl State {
    async fn save_rooms(&self) {
        let rooms = self.rooms.lock().await.clone();
        let _ = std::fs::write(rooms_file(), serde_json::to_string_pretty(&rooms).unwrap_or_default());
    }

    /// The room for a session name (HUB = Claude Chat): reuse, find by title, or create.
    async fn ensure_room(client: &Client, owner: &UserId, rooms: &mut HashMap<String, OwnedRoomId>, key: &str) -> anyhow::Result<OwnedRoomId> {
        let title = title(key);
        let mut room = rooms.get(key).and_then(|id| client.get_room(id)).filter(|r| r.state() == matrix_sdk::RoomState::Joined);
        if room.is_none() {
            room = client.joined_rooms().into_iter().find(|r| r.name().as_deref() == Some(title.as_str()));
        }
        let room = match room {
            Some(r) => r,
            None => {
                let mut req = CreateRoom::new();
                req.name = Some(title.clone());
                req.topic = Some(if key == HUB {
                    "Claude Code en general: preguntas rápidas, abrir y cerrar sesiones.".into()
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

    async fn touch_menu(&self, session: &str) {
        self.menus.lock().await.insert(session.to_string(), Instant::now());
    }

    async fn post(&self, room_id: &OwnedRoomId, text: &str, notice: bool) -> Option<OwnedEventId> {
        let room = self.client.get_room(room_id)?;
        let mut last = None;
        for part in chunks(text, CHUNK) {
            let content = if notice { RoomMessageEventContent::notice_plain(part) } else { RoomMessageEventContent::text_plain(part) };
            // The SDK does not retry network failures. One transaction id for every attempt, so
            // the server drops a repeat whose first try did arrive.
            let txn = matrix_sdk::ruma::TransactionId::new();
            for wait in [5, 15, 40, 0] {
                match room.send(content.clone()).with_transaction_id(txn.clone()).await {
                    Ok(r) => {
                        last = Some(r.response.event_id);
                        break;
                    }
                    Err(e) if wait > 0 => {
                        log(format!("send failed, retrying in {wait} s: {e}"));
                        tokio::time::sleep(Duration::from_secs(wait)).await;
                    }
                    Err(e) => log(format!("send failed, message lost: {e}")),
                }
            }
        }
        last
    }

    async fn hub_notice(&self, text: &str) {
        self.post(&self.hub_room, text, true).await;
    }

    async fn deliver(&self, session: &str, content: String, mut meta: Map<String, Value>) -> bool {
        let sessions = self.sessions.lock().await;
        let Some(s) = sessions.iter().find(|s| s.name == session) else { return false };
        meta.insert("session".into(), json!(session));
        let _ = s.tx.send(Msg::Push { content, meta });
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
                format!("{} ({request_id}).", if allow { "Permitido" } else { "Denegado" })
            }
            None => format!("La sesión {session} ya no está conectada."),
        }
    }

    /// A small file from a session, posted inside its own room.
    async fn send_file(&self, name: &str, path: &str, caption: &str) -> anyhow::Result<()> {
        use matrix_sdk::attachment::AttachmentConfig;
        use matrix_sdk::ruma::events::room::message::TextMessageEventContent;
        let data = tokio::fs::read(path).await?;
        let file = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
        let mime = mime_for(&file);
        let room = self.client.get_room(&self.room_for(name).await?).context("room missing")?;
        let mut config = AttachmentConfig::new();
        if !caption.is_empty() {
            config = config.caption(Some(TextMessageEventContent::plain(caption)));
        }
        room.send_attachment(file, &mime, data, config).await?;
        Ok(())
    }

    /// Output from a session, in its own room (a normal message, so the phone rings).
    async fn from_session(&self, name: &str, text: &str) {
        if let Ok(room) = self.room_for(name).await {
            self.post(&room, text, false).await;
        }
    }

    /// Every open Claude Code session except the hub: the ones linked to the phone, plus the ones
    /// Claude Code lists in ~/.claude/sessions (also started without claudechat). The pid comes
    /// from the shim, or from that list by folder (sessions linked by older shims have none).
    async fn all_sessions(&self) -> Vec<Open> {
        let disk = claude_sessions();
        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        let hub_dir = paths::home().join("hub").to_string_lossy().to_string();
        let mut out: Vec<Open> = vec![];
        for s in self.sessions.lock().await.iter().filter(|s| s.name != HUB) {
            let pid = if s.pid != 0 { s.pid } else { disk.iter().find(|(_, d)| same(d, &s.dir)).map(|(p, _)| *p).unwrap_or(0) };
            out.push(Open { name: s.name.clone(), dir: s.dir.clone(), pid, phone: true });
        }
        for (pid, dir) in disk {
            if same(&dir, &hub_dir) || out.iter().any(|o| o.pid == pid || same(&o.dir, &dir)) {
                continue;
            }
            out.push(Open { name: crate::mcp::session_name(std::path::Path::new(&dir)), dir, pid, phone: false });
        }
        out
    }

    /// Close a session by name or name prefix: kill its claude process (its Warp tab closes too).
    async fn close(&self, key: &str) -> String {
        let key = key.trim().to_lowercase();
        let all = self.all_sessions().await;
        let hits: Vec<&Open> = all.iter().filter(|s| s.name.starts_with(&key)).collect();
        let s = match hits.as_slice() {
            [] => return format!("No hay ninguna sesión abierta llamada {key}."),
            [one] => *one,
            many => match many.iter().find(|s| s.name == key) {
                Some(s) => *s,
                None => return format!("{key} coincide con varias: {}.", many.iter().map(|s| format!("{} ({})", s.name, s.dir)).collect::<Vec<_>>().join(", ")),
            },
        };
        if s.pid == 0 {
            return format!("No encuentro el proceso de {} ({}).", s.name, s.dir);
        }
        let ok = std::process::Command::new("taskkill").args(["/PID", &s.pid.to_string(), "/T", "/F"]).output().is_ok_and(|o| o.status.success());
        if ok { format!("Sesión {} cerrada.", s.name) } else { format!("No pude cerrar {} (pid {}).", s.name, s.pid) }
    }

    async fn status_text(&self) -> String {
        let list: Vec<String> = self
            .all_sessions()
            .await
            .iter()
            .map(|s| format!("{} ({}){}", s.name, s.dir, if s.phone { "" } else { " [sin chat en el celular]" }))
            .collect();
        format!("running as {}, sessions: {}", self.me, if list.is_empty() { "none".into() } else { list.join("; ") })
    }

    /// The folder files from the phone go to: the session's own folder, else the inbox.
    async fn session_dir(&self, session: &str) -> PathBuf {
        let dir = self.sessions.lock().await.iter().find(|s| s.name == session).map(|s| PathBuf::from(&s.dir));
        dir.filter(|d| d.is_dir()).unwrap_or_else(|| paths::inbox(session))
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

/// Saves a file the owner sent from the phone into `dir`; returns the local path.
async fn save_attachment(state: &State, dir: PathBuf, msg: &MessageType) -> Option<PathBuf> {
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
    std::fs::create_dir_all(&dir).ok()?;
    let mut path = dir.join(&safe);
    if path.exists() {
        let p = std::path::Path::new(&safe);
        let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        path = dir.join(format!("{stem}-{}{ext}", now_secs()));
    }
    std::fs::write(&path, data).ok()?;
    Some(path)
}

/// A voice message: transcribed on this PC, the text goes to Claude instead of the file. The
/// audio waits AUDIO_KEEP in ~/.claudechat/audio (Claude copies it out if the owner asks to keep
/// it), then it is deleted. Returns the content to deliver.
async fn voice(state: &State, msg: &MessageType, meta: &mut Map<String, Value>) -> Option<String> {
    let path = save_attachment(state, paths::home().join("audio"), msg).await?;
    let stt = state.stt.clone();
    let p = path.clone();
    let text = tokio::task::spawn_blocking(move || stt.transcribe(&p)).await.ok().map(|r| r.map_err(|e| format!("{e:#}")));
    let p = path.clone();
    tokio::spawn(async move {
        tokio::time::sleep(AUDIO_KEEP).await;
        let _ = std::fs::remove_file(p);
    });
    meta.insert("audio_path".into(), json!(path.to_string_lossy()));
    Some(match text {
        Some(Ok(t)) if !t.is_empty() => t,
        Some(Ok(_)) => "(audio sin voz reconocible)".into(),
        Some(Err(e)) => {
            log(format!("transcription failed: {e}"));
            meta.insert("transcription_error".into(), json!(e));
            "(audio que no pude transcribir)".into()
        }
        None => "(audio que no pude transcribir)".into(),
    })
}

/// One shim, `claudechat start`, hook or control client connected over the pipe.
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
    let mut launch_dir: Option<String> = None;
    while let Ok(Some(line)) = lines.next_line().await {
        let Some(msg) = ipc::decode(&line) else { continue };
        match msg {
            Msg::Hello { name, dir, hub, pid } => {
                let id = state.next_id.fetch_add(1, Ordering::Relaxed);
                let base = if hub { HUB.to_string() } else { name };
                let name = {
                    let mut sessions = state.sessions.lock().await;
                    let mut n = base.clone();
                    let mut i = 2;
                    while sessions.iter().any(|s| s.name == n) {
                        n = format!("{base}-{i}");
                        i += 1;
                    }
                    sessions.push(Sess { id, name: n.clone(), dir: dir.clone(), pid, tx: tx.clone() });
                    n
                };
                // Connected: the startup questions are over (maybe answered at the PC). Tell
                // `claudechat start` to stop watching the screen.
                if let Some((_, _, l)) = state.launches.lock().await.remove(&dir.to_lowercase()) {
                    let _ = l.send(Msg::Info { text: "connected".into() });
                }
                let _ = tx.send(Msg::Assigned { name: name.clone() });
                me = Some((id, name.clone()));
                if !state.leaving.lock().await.remove(&name) {
                    let st = state.clone();
                    tokio::spawn(async move {
                        if let Ok(room) = st.room_for(&name).await {
                            st.post(&room, &format!("Sesión {name} conectada."), true).await;
                        }
                    });
                }
            }
            // `claudechat start` answers the startup questions itself; it waits here for the Hello.
            Msg::Launch { name, dir, prompt } => {
                // Keyed by folder, any case. A second start in the same folder takes the slot;
                // the first stops waiting (shortcut: it then reports nothing if it never links).
                let dir = dir.to_lowercase();
                if let Some((_, _, old)) = state.launches.lock().await.insert(dir.clone(), (name, prompt, tx.clone())) {
                    let _ = old.send(Msg::Info { text: "replaced".into() });
                }
                launch_dir = Some(dir);
            }
            // Without Hello: the headless hub's MCP server (share_file), so it goes to Claude Chat.
            Msg::Reply { text } => {
                let name = me.as_ref().map_or(HUB, |(_, n)| n.as_str());
                state.from_session(name, &text).await;
            }
            Msg::File { path, caption } => {
                let name = me.as_ref().map_or(HUB, |(_, n)| n.as_str());
                if let Err(e) = state.send_file(name, &path, &caption).await {
                    log(format!("send file failed: {e:#}"));
                    state.from_session(name, &format!("No pude enviar el archivo {path}: {e}")).await;
                }
                if me.is_none() {
                    let _ = tx.send(Msg::Info { text: "sent".into() });
                }
            }
            Msg::Perm { id, tool, desc, preview } => {
                if let Some((_, name)) = &me {
                    state.perms.lock().await.insert(id.clone(), name.clone());
                    state.from_session(name, &format!("Permiso pedido ({id})\n{tool}: {desc}\n{preview}\nResponde: y {id}  o  n {id}")).await;
                }
            }
            Msg::Hook { dir, text } => {
                let names: Vec<String> = state.sessions.lock().await.iter().filter(|s| s.dir == dir).map(|s| s.name.clone()).collect();
                for name in names {
                    state.from_session(&name, &text).await;
                }
            }
            Msg::Close { name } => {
                let _ = tx.send(Msg::Info { text: state.close(&name).await });
            }
            Msg::Type { name, text } => {
                let _ = tx.send(Msg::Info { text: slash(&state, &name, &text, None).await });
            }
            Msg::Screen { name } => {
                let _ = tx.send(Msg::Info { text: screen(&state, &name).await });
            }
            // A session typed a command into its own terminal (terminal_command): its menu, if
            // one opens, goes to the session's room.
            Msg::WatchMenu => {
                if let Some((_, name)) = &me {
                    if let (Ok(pid), Ok(room)) = (session_pid(&state, name).await, state.room_for(name).await) {
                        watch(&state, name, pid, room).await;
                    }
                }
            }
            Msg::Keys { name, keys: k } => {
                let _ = tx.send(Msg::Info { text: keys(&state, &name, &k).await });
            }
            Msg::Status => {
                let _ = tx.send(Msg::Info { text: state.status_text().await });
            }
            Msg::Quit => {
                let _ = quit.send(());
            }
            _ => {}
        }
    }

    if let Some(dir) = launch_dir {
        let mut l = state.launches.lock().await;
        if l.get(&dir).is_some_and(|(_, _, t)| t.same_channel(&tx)) {
            l.remove(&dir);
        }
    }
    if let Some((id, name)) = me {
        state.sessions.lock().await.retain(|s| s.id != id);
        state.leaving.lock().await.insert(name.clone());
        let st = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(OFFLINE_GRACE).await;
            let back = st.sessions.lock().await.iter().any(|s| s.name == name);
            if !back && st.leaving.lock().await.remove(&name) {
                if let Ok(room) = st.room_for(&name).await {
                    st.post(&room, &format!("Sesión {name} desconectada."), true).await;
                }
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
    client.sync_once(SyncSettings::default()).await?;

    let mut rooms = load_rooms();
    // The old "Claude · General" room becomes Claude Chat (same room, renamed).
    if let Some(id) = rooms.remove(OLD_GENERAL) {
        if let Some(room) = client.get_room(&id) {
            if let Err(e) = room.set_name(HUB_TITLE.into()).await {
                log(format!("renaming General failed: {e}"));
            }
            let topic = "Claude Code en general: preguntas rápidas, abrir y cerrar sesiones.";
            let _ = room.set_room_topic(topic).await;
        }
        rooms.entry(HUB.to_string()).or_insert(id);
    }
    let hub_room = State::ensure_room(&client, &owner, &mut rooms, HUB).await?;
    let state = Arc::new(State {
        client: client.clone(),
        owner,
        me,
        hub_room,
        rooms: Mutex::new(rooms),
        sessions: Default::default(),
        perms: Default::default(),
        leaving: Default::default(),
        launches: Default::default(),
        stt: Stt::new(),
        hub: Default::default(),
        next_id: AtomicU64::new(1),
        menus: Default::default(),
        menu_turn: Default::default(),
        seen: Default::default(),
    });
    state.save_rooms().await;

    client.add_event_handler_context(state.clone());
    client.add_event_handler(on_room_message);
    // Accept nothing else: the bot only lives in rooms it created.

    let sync_client = client.clone();
    tokio::spawn(async move {
        loop {
            // No token: the SDK resumes from the last sync it stored. A fixed token here made every
            // restart after a failed sync (the PC asleep, the network gone) replay each message
            // since the daemon started.
            let settings = SyncSettings::default().timeout(Duration::from_secs(30));
            let r = sync_client
                .sync_with_callback(settings, |_| async {
                    LAST_SYNC.store(unix_now(), Ordering::Relaxed);
                    if SYNC_DOWN.swap(false, Ordering::Relaxed) {
                        log("sync back");
                    }
                    matrix_sdk::LoopCtrl::Continue
                })
                .await;
            if let Err(e) = r {
                SYNC_DOWN.store(true, Ordering::Relaxed);
                LAST_SYNC.store(unix_now(), Ordering::Relaxed);
                log(format!("sync stopped: {e}, retrying in 10 s"));
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    });

    // Claude Chat's answers go to its room as normal messages (the phone rings).
    let (answers_tx, mut answers_rx) = mpsc::unbounded_channel::<String>();
    let st = state.clone();
    tokio::spawn(async move {
        while let Some(text) = answers_rx.recv().await {
            st.post(&st.hub_room, &text, false).await;
        }
    });
    let (quit_tx, mut quit_rx) = mpsc::unbounded_channel::<()>();
    log("daemon ready");
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    let mut empty_since = Some(Instant::now());
    LAST_SYNC.store(unix_now(), Ordering::Relaxed);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if unix_now().saturating_sub(LAST_SYNC.load(Ordering::Relaxed)) >= SYNC_STALL.as_secs() {
                    log("Matrix sync silent for 10 minutes, exiting so a fresh daemon takes over");
                    let _ = tokio::time::timeout(Duration::from_secs(5), state.hub.stop()).await;
                    std::process::exit(1);
                }
                // Claude Chat follows the tray switch.
                let on = crate::hub::is_on();
                let running = state.hub.running().await;
                if on && !running {
                    if let Err(e) = state.hub.start(answers_tx.clone()).await {
                        log(format!("Claude Chat failed to start: {e:#}"));
                    }
                } else if !on && running {
                    state.hub.stop().await;
                }
                // With the tray up the daemon stays even when off, to hear "activate" from the phone.
                let busy = on || tray_alive() || !state.sessions.lock().await.is_empty() || !state.launches.lock().await.is_empty();
                if busy {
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
                state.hub.stop().await;
                state.hub_notice("claudechat apagado.").await;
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

async fn on_room_message(ev: OriginalSyncRoomMessageEvent, room: Room, Ctx(state): Ctx<Arc<State>>) {
    if ev.sender != state.owner || ev.sender == state.me {
        return;
    }
    // Each event once, even if a sync hands it back: a replay would retype slash commands,
    // re-answer permissions and deliver old messages to Claude as new.
    {
        let mut seen = state.seen.lock().await;
        if seen.contains(&ev.event_id) {
            log(format!("duplicate event {} skipped", ev.event_id));
            return;
        }
        if seen.len() >= 1000 {
            seen.pop_front();
        }
        seen.push_back(ev.event_id.clone());
    }
    if matches!(ev.content.relates_to, Some(Relation::Replacement(_))) {
        return; // edits
    }
    let room_id = room.room_id().to_owned();
    let body = ev.content.body().to_string();
    let is_hub = room_id == state.hub_room;
    let session = if is_hub {
        HUB.to_string()
    } else {
        let rooms = state.rooms.lock().await;
        match rooms.iter().find(|(_, id)| **id == room_id) {
            Some((k, _)) => k.clone(),
            None => return,
        }
    };

    if let Some((id, allow)) = parse_verdict(&body) {
        let t = state.verdict(&id, allow).await;
        state.post(&room_id, &t, true).await;
        return;
    }
    if is_hub {
        if let Some(on) = hub_switch(&body) {
            let t = match crate::hub::set_on(on) {
                Ok(()) if on => "Claude Chat encendido, arranca en unos segundos.".to_string(),
                Ok(()) => "Claude Chat apagado. Escribe activate para encenderlo.".to_string(),
                Err(e) => format!("No pude cambiar el estado de Claude Chat: {e}"),
            };
            state.post(&room_id, &t, true).await;
            return;
        }
    }

    // "/clear", "/compact", "/model sonnet": Claude Code commands, typed into the terminal.
    if body.starts_with('/') && matches!(ev.content.msgtype, MessageType::Text(_)) {
        let t = slash(&state, &session, body.trim(), Some(room_id.clone())).await;
        state.post(&room_id, &t, true).await;
        return;
    }
    if !is_hub && matches!(ev.content.msgtype, MessageType::Text(_)) {
        if body.trim().eq_ignore_ascii_case("!pantalla") {
            let t = screen(&state, &session).await;
            state.post(&room_id, &t, false).await;
            return;
        }
    }

    let mut meta = Map::new();
    meta.insert("ts".into(), json!(ev.origin_server_ts.as_secs().to_string()));
    if is_hub {
        to_hub(&state, &room_id, body, &ev.content.msgtype, meta).await;
        return;
    }
    let content = if matches!(ev.content.msgtype, MessageType::Audio(_)) {
        voice(&state, &ev.content.msgtype, &mut meta).await.unwrap_or(body)
    } else {
        let dir = state.session_dir(&session).await;
        if let Some(p) = save_attachment(&state, dir, &ev.content.msgtype).await {
            meta.insert("file_path".into(), json!(p.to_string_lossy()));
        }
        body
    };
    // Menu answers, typed or spoken, go to the menu and never to Claude.
    if matches!(ev.content.msgtype, MessageType::Text(_) | MessageType::Audio(_)) {
        if let Some(t) = menu_input(&state, &session, content.trim()).await {
            state.post(&room_id, &t, false).await;
            return;
        }
    }
    if !state.deliver(&session, content, meta).await {
        state.post(&room_id, &format!("La sesión {session} no está abierta. Pídele a Claude Chat que la abra."), true).await;
    }
}

/// The claude process of an open session, or what to tell the phone.
async fn session_pid(state: &State, session: &str) -> Result<u32, String> {
    let all = state.all_sessions().await;
    match all.iter().find(|s| s.name == session) {
        None => Err(format!("La sesión {session} no está abierta.")),
        Some(s) if s.pid == 0 => Err(format!("No encuentro el proceso de {session}.")),
        Some(s) => Ok(s.pid),
    }
}

/// A slash command from the phone. Sessions: typed into their terminal; if it opens a menu, the
/// menu goes to `menu_to`. Claude Chat (headless) only knows /clear, which starts a new conversation.
async fn slash(state: &Arc<State>, session: &str, cmd: &str, menu_to: Option<OwnedRoomId>) -> String {
    if session == HUB {
        if cmd == "/clear" || cmd == "/new" {
            state.hub.stop().await; // the tick starts a fresh one within seconds
            return "Claude Chat empieza una conversación nueva.".into();
        }
        return "Claude Chat solo entiende /clear. Los demás comandos funcionan en el chat de cada sesión.".into();
    }
    let pid = match session_pid(state, session).await {
        Ok(p) => p,
        Err(t) => return t,
    };
    let cmd2 = cmd.to_string();
    match tokio::task::spawn_blocking(move || crate::launch::spawn_type(pid, &cmd2)).await {
        Ok(Ok(())) => {
            if let Some(room) = menu_to {
                watch(state, session, pid, room).await;
            }
            format!("Escrito en la terminal de {session}: {cmd}")
        }
        Ok(Err(e)) => format!("No pude escribir en la terminal de {session}: {e:#}"),
        Err(e) => format!("No pude escribir en la terminal de {session}: {e}"),
    }
}

/// The end of a session's terminal ("!pantalla" from the phone, session_screen from Claude Chat).
async fn screen(state: &State, session: &str) -> String {
    let pid = match session_pid(state, session).await {
        Ok(p) => p,
        Err(t) => return t,
    };
    match tokio::task::spawn_blocking(move || crate::launch::spawn_screen(pid)).await {
        Ok(Ok(s)) => match crate::launch::menu(&s) {
            Some(m) => {
                state.touch_menu(session).await;
                crate::launch::menu_text(&m)
            }
            None => crate::launch::tail(&s, 25),
        },
        Ok(Err(e)) => format!("No pude leer la terminal de {session}: {e:#}"),
        Err(e) => format!("No pude leer la terminal de {session}: {e}"),
    }
}

/// Keys from Claude Chat (session_keys) in a session's terminal: a lone number picks that option.
async fn keys(state: &State, session: &str, spec: &str) -> String {
    let Some(input) = crate::launch::parse_input(spec) else {
        return format!("Teclas desconocidas: {spec}");
    };
    match session_pid(state, session).await {
        Ok(pid) => {
            let _turn = state.menu_turn.lock().await;
            state.touch_menu(session).await;
            let r = crate::launch::act(pid, input).await.unwrap_or_else(|e| format!("No pude presionar las teclas en {session}: {e:#}"));
            state.touch_menu(session).await;
            r
        }
        Err(t) => t,
    }
}

/// After typing a command into session `pid`: send its menu to `room` if one opens. The session
/// counts as in a menu from now, so answers sent before the menu shows are not delivered.
async fn watch(state: &Arc<State>, session: &str, pid: u32, room: OwnedRoomId) {
    state.touch_menu(session).await;
    let (st, name) = (state.clone(), session.to_string());
    tokio::spawn(async move {
        if let Some(m) = crate::launch::watch_menu(pid).await {
            st.touch_menu(&name).await;
            st.post(&room, &m, false).await;
        }
    });
}

/// A phone message (text or transcribed voice) while a menu may be open: Some(answer) if it went
/// to the menu or was held back, None if it is an ordinary message for Claude (see menu_route).
async fn menu_input(state: &State, session: &str, body: &str) -> Option<String> {
    let input = crate::launch::parse_input(body);
    let recent = state.menus.lock().await.get(session).is_some_and(|t| t.elapsed() < MENU_GRACE);
    if input.is_none() && !recent {
        return None; // ordinary message, no menu lately: no screen read
    }
    let _turn = state.menu_turn.lock().await;
    let pid = match session_pid(state, session).await {
        Ok(p) => p,
        Err(t) => return recent.then_some(t),
    };
    // A panel (/usage) counts as open too, so "esc" from the phone closes it.
    let open = matches!(crate::launch::open_menu(pid).await, Ok((m, s)) if m.is_some() || crate::launch::panel(&s).is_some());
    match crate::router::menu_route(input.is_some(), recent, open) {
        MenuRoute::Deliver => None,
        MenuRoute::HoldClosed => Some(format!("No hay un menú abierto en {session}, así que no le pasé «{body}» a Claude. Si era para Claude, escríbelo con más palabras.")),
        MenuRoute::HoldUnclear => Some(format!(
            "El menú de {session} sigue abierto y no entendí «{body}» como respuesta, así que no se lo pasé a Claude (no lo leería hasta cerrar el menú). {}",
            crate::launch::MENU_HELP
        )),
        MenuRoute::Press => {
            state.touch_menu(session).await;
            let r = crate::launch::act(pid, input?).await.unwrap_or_else(|e| format!("No pude presionar las teclas en {session}: {e:#}"));
            state.touch_menu(session).await;
            Some(r)
        }
    }
}

// A phone message for the headless hub, with voice and files turned into text lines.
async fn to_hub(state: &State, room_id: &OwnedRoomId, body: String, msg: &MessageType, mut meta: Map<String, Value>) {
    if !crate::hub::is_on() {
        state.post(room_id, "Claude Chat está apagado. Escribe activate para encenderlo.", true).await;
        return;
    }
    let text = if matches!(msg, MessageType::Audio(_)) {
        let t = voice(state, msg, &mut meta).await.unwrap_or(body);
        match meta.get("audio_path").and_then(|v| v.as_str()) {
            Some(p) => format!("{t}\n[audio: {p}]"),
            None => t,
        }
    } else {
        match save_attachment(state, crate::hub::dir().join("archivos"), msg).await {
            Some(p) => format!("{body}\n[archivo: {}]", p.display()),
            None => body,
        }
    };
    for _ in 0..2 {
        if state.hub.send(&text).await.is_ok() {
            return;
        }
        // Not running yet (or it died): the tick restarts it within seconds.
        tokio::time::sleep(Duration::from_secs(6)).await;
    }
    state.post(room_id, "Claude Chat no responde. Revisa el ícono de claudechat en el PC.", true).await;
}
