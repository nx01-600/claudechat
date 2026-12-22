//! Matrix (Element X): one login, one end-to-end encrypted device, one room per session.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context;
use matrix_sdk::config::SyncSettings;
use matrix_sdk::encryption::EncryptionSettings;
use matrix_sdk::event_handler::Ctx;
use matrix_sdk::media::{MediaFormat, MediaRequestParameters};
use matrix_sdk::room::Room;
use matrix_sdk::ruma::api::client::room::create_room::v3::{Request as CreateRoom, RoomPreset};
use matrix_sdk::ruma::events::InitialStateEvent;
use matrix_sdk::ruma::events::room::encrypted::OriginalSyncRoomEncryptedEvent;
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::events::room::message::{MessageType, OriginalSyncRoomMessageEvent, Relation, RoomMessageEventContent};
use matrix_sdk::ruma::{OwnedRoomId, OwnedUserId};
use matrix_sdk::{Client, RoomMemberships};
use tokio::sync::mpsc;

use crate::chat::{Attachment, HUB_TITLE, Inbound, Kind, LAST_SYNC, Src, chunks, log, unix_now};
use crate::mcp::HUB;
use crate::paths;

/// Key the hub room had before it was renamed.
const OLD_GENERAL: &str = "General";
const CHUNK: usize = 30_000;
/// Set when a sync fails, so the log shows when it came back.
static SYNC_DOWN: AtomicBool = AtomicBool::new(false);

fn env(name: &str) -> anyhow::Result<String> {
    paths::setting(name).with_context(|| format!("{name} is not set: run `remoteagent setup` (or set it in wallenv)"))
}

pub struct Matrix {
    client: Client,
    owner: OwnedUserId,
}

/// What the event handler needs.
#[derive(Clone)]
struct Handler {
    owner: OwnedUserId,
    me: OwnedUserId,
    tx: mpsc::UnboundedSender<Inbound>,
}

async fn login() -> anyhow::Result<Client> {
    let hs = paths::setting("MATRIX_HOMESERVER_URL").unwrap_or_else(|| "https://matrix.org".into());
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
    let mut login = client.matrix_auth().login_username(&user, &password).initial_device_display_name("remoteagent");
    if let Some(s) = &saved {
        login = login.device_id(s.meta.device_id.as_str());
    }
    login.send().await.context("Matrix login failed")?;
    let session = client.matrix_auth().session().context("no session after login")?;
    std::fs::write(&session_file, serde_json::to_string(&session)?)?;
    Ok(client)
}

impl Matrix {
    pub async fn connect(rooms: &mut HashMap<String, String>, tx: mpsc::UnboundedSender<Inbound>) -> anyhow::Result<Matrix> {
        let owner: OwnedUserId = env("MATRIX_OWNER")?.parse().context("MATRIX_OWNER must look like @name:matrix.org")?;
        let client = login().await?;
        let me = client.user_id().context("no user id")?.to_owned();
        log(format!("logged in as {me}"));
        if let Some(key) = paths::setting("MATRIX_BOT_RECOVERY_KEY") {
            if let Err(e) = client.encryption().recovery().recover(&key).await {
                log(format!("recovery failed: {e}"));
            }
        }
        // Skip whatever arrived while the daemon was off: sync once before adding handlers.
        client.sync_once(SyncSettings::default()).await?;

        // The old "Claude · General" room becomes Claude Chat (same room, renamed).
        if let Some(id) = rooms.remove(OLD_GENERAL) {
            if let Some(room) = OwnedRoomId::try_from(id.as_str()).ok().and_then(|r| client.get_room(&r)) {
                if let Err(e) = room.set_name(HUB_TITLE.into()).await {
                    log(format!("renaming General failed: {e}"));
                }
                let _ = room.set_room_topic(&crate::chat::topic(HUB)).await;
            }
            rooms.entry(HUB.to_string()).or_insert(id);
        }

        client.add_event_handler_context(Handler { owner: owner.clone(), me, tx });
        client.add_event_handler(on_room_message);
        client.add_event_handler(on_undecrypted);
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
        Ok(Matrix { client, owner })
    }

    pub fn me(&self) -> String {
        self.client.user_id().map(|u| u.to_string()).unwrap_or_default()
    }

    pub async fn room(&self, key: &str, known: Option<&str>) -> anyhow::Result<String> {
        let title = crate::chat::title(key);
        let client = &self.client;
        let mut room = known
            .and_then(|id| OwnedRoomId::try_from(id).ok())
            .and_then(|id| client.get_room(&id))
            .filter(|r| r.state() == matrix_sdk::RoomState::Joined);
        if room.is_none() {
            room = client.joined_rooms().into_iter().find(|r| r.name().as_deref() == Some(title.as_str()));
        }
        let room = match room {
            Some(r) => r,
            None => {
                let mut req = CreateRoom::new();
                req.name = Some(title.clone());
                req.topic = Some(crate::chat::topic(key));
                req.invite = vec![self.owner.clone()];
                req.preset = Some(RoomPreset::TrustedPrivateChat);
                req.initial_state = vec![InitialStateEvent::with_empty_state_key(RoomEncryptionEventContent::with_recommended_defaults()).to_raw_any()];
                log(format!("creating room {title}"));
                client.create_room(req).await?
            }
        };
        // Re-invite the owner if they left.
        let member = room.get_member_no_sync(&self.owner).await.ok().flatten();
        let inside = member.is_some_and(|m| RoomMemberships::ACTIVE.matches(m.membership()));
        if !inside {
            let _ = room.invite_user_by_id(&self.owner).await;
        }
        Ok(room.room_id().to_string())
    }

    fn get(&self, room: &str) -> Option<Room> {
        self.client.get_room(&OwnedRoomId::try_from(room).ok()?)
    }

    pub async fn post(&self, room_id: &str, text: &str, notice: bool) {
        let Some(room) = self.get(room_id) else { return };
        for part in chunks(text, CHUNK) {
            let content = if notice { RoomMessageEventContent::notice_plain(part) } else { RoomMessageEventContent::text_plain(part) };
            // The SDK does not retry network failures. One transaction id for every attempt, so
            // the server drops a repeat whose first try did arrive.
            let txn = matrix_sdk::ruma::TransactionId::new();
            for wait in [5, 15, 40, 0] {
                match room.send(content.clone()).with_transaction_id(txn.clone()).await {
                    Ok(_) => break,
                    Err(e) if wait > 0 => {
                        log(format!("send failed, retrying in {wait} s: {e}"));
                        tokio::time::sleep(Duration::from_secs(wait)).await;
                    }
                    Err(e) => log(format!("send failed, message lost: {e}")),
                }
            }
        }
    }

    pub async fn read(&self, room: &str, id: &str) {
        use matrix_sdk::ruma::api::client::receipt::create_receipt::v3::ReceiptType;
        use matrix_sdk::ruma::events::receipt::ReceiptThread;
        let (Some(room), Ok(id)) = (self.get(room), matrix_sdk::ruma::OwnedEventId::try_from(id)) else { return };
        if let Err(e) = room.send_single_receipt(ReceiptType::Read, ReceiptThread::Unthreaded, id).await {
            log(format!("read receipt failed: {e}"));
        }
    }

    pub async fn send_file(&self, room: &str, path: &str, caption: &str) -> anyhow::Result<()> {
        use matrix_sdk::attachment::AttachmentConfig;
        use matrix_sdk::ruma::events::room::message::TextMessageEventContent;
        let data = tokio::fs::read(path).await?;
        let file = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
        let mime: mime::Mime = crate::chat::mime_for(&file).parse().unwrap_or(mime::APPLICATION_OCTET_STREAM);
        let room = self.get(room).context("room missing")?;
        let mut config = AttachmentConfig::new();
        if !caption.is_empty() {
            config = config.caption(Some(TextMessageEventContent::plain(caption)));
        }
        room.send_attachment(file, &mime, data, config).await?;
        Ok(())
    }

    pub async fn download(&self, a: &Attachment) -> anyhow::Result<Vec<u8>> {
        let Src::Matrix(source) = &a.src else { anyhow::bail!("not a Matrix file") };
        let req = MediaRequestParameters { source: source.clone(), format: MediaFormat::File };
        Ok(self.client.media().get_media_content(&req, true).await?)
    }
}

async fn on_room_message(ev: OriginalSyncRoomMessageEvent, room: Room, Ctx(h): Ctx<Handler>) {
    if ev.sender != h.owner || ev.sender == h.me {
        return;
    }
    if matches!(ev.content.relates_to, Some(Relation::Replacement(_))) {
        return; // edits
    }
    let (kind, file) = match &ev.content.msgtype {
        MessageType::Text(_) => (Kind::Text, None),
        MessageType::Audio(c) => (Kind::Voice, Some(Attachment { name: c.filename().to_string(), src: Src::Matrix(c.source.clone()) })),
        MessageType::File(c) => (Kind::File, Some(Attachment { name: c.filename().to_string(), src: Src::Matrix(c.source.clone()) })),
        MessageType::Image(c) => (Kind::File, Some(Attachment { name: c.filename().to_string(), src: Src::Matrix(c.source.clone()) })),
        MessageType::Video(c) => (Kind::File, Some(Attachment { name: c.filename().to_string(), src: Src::Matrix(c.source.clone()) })),
        _ => (Kind::Other, None),
    };
    let reply_to = match &ev.content.relates_to {
        Some(Relation::Reply(r)) => replied_text(&room, &r.in_reply_to.event_id).await,
        _ => None,
    };
    let _ = h.tx.send(Inbound {
        room: room.room_id().to_string(),
        id: ev.event_id.to_string(),
        ts: ev.origin_server_ts.as_secs().into(),
        body: ev.content.body().to_string(),
        kind,
        file,
        reply_to,
    });
}

/// A message whose key has not arrived yet (common after a network cut). The SDK never hands it
/// over again, so it was lost without a trace: fetch it until it decrypts, then handle it as new.
async fn on_undecrypted(ev: OriginalSyncRoomEncryptedEvent, room: Room, Ctx(h): Ctx<Handler>) {
    if ev.sender != h.owner {
        return;
    }
    log(format!("cannot decrypt {} yet, waiting for its key", ev.event_id));
    // In the background: the key arrives through the same sync that is waiting for this handler.
    tokio::spawn(async move {
        for wait in [2, 5, 10, 20, 30] {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            let Ok(found) = room.load_or_fetch_event(&ev.event_id, None).await else { continue };
            if found.kind.is_utd() {
                continue;
            }
            log(format!("{} decrypted late", ev.event_id));
            // Anything but a message (a reaction) does not parse as one: nothing to do.
            if let Ok(m) = found.raw().deserialize_as_unchecked::<OriginalSyncRoomMessageEvent>() {
                on_room_message(m, room, Ctx(h)).await;
            }
            return;
        }
        log(format!("gave up decrypting {}", ev.event_id));
        let text = "Me llegó un mensaje tuyo que no pude descifrar. Reenvíalo, por favor.";
        if let Err(e) = room.send(RoomMessageEventContent::text_plain(text)).await {
            log(format!("send failed, message lost: {e}"));
        }
    });
}

/// The body of the event the owner replied to (decrypted), if it can be loaded.
async fn replied_text(room: &Room, id: &matrix_sdk::ruma::EventId) -> Option<String> {
    let ev = room.load_or_fetch_event(id, None).await.ok()?;
    let content = ev.raw().get_field::<serde_json::Value>("content").ok()??;
    content["body"].as_str().map(str::to_string)
}
