//! End-to-end check of the Telegram transport: the real daemon and a real session shim against a
//! fake Bot API on localhost, with a private home folder and pipe (the installed remoteagent is
//! never touched).

use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::{Mutex, Notify};

const OWNER: i64 = 42;
const TOPIC: i64 = 77;
/// How long the fake API takes to find a file.
const SLOW_FILE: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Fake {
    updates: VecDeque<Value>,
    next_update: i64,
    /// (method, body) of every call the daemon made.
    calls: Vec<(String, Value)>,
    next_msg: i64,
}

type Shared = (Arc<Mutex<Fake>>, Arc<Notify>);

async fn answer(method: &str, body: Value, (fake, notify): &Shared) -> Value {
    if method != "getUpdates" {
        fake.lock().await.calls.push((method.to_string(), body.clone()));
    }
    match method {
        "getMe" => json!({"id": 1, "is_bot": true, "username": "testbot"}),
        "getUpdates" => {
            let offset = body["offset"].as_i64().unwrap_or(0);
            if offset < 0 {
                return json!([]);
            }
            let wait = body["timeout"].as_u64().unwrap_or(0).min(1);
            let mut waited = false;
            loop {
                {
                    let mut f = fake.lock().await;
                    f.updates.retain(|u| u["update_id"].as_i64().unwrap_or(0) >= offset);
                    if !f.updates.is_empty() || waited || wait == 0 {
                        return json!(f.updates.iter().cloned().collect::<Vec<_>>());
                    }
                }
                let _ = tokio::time::timeout(Duration::from_secs(wait), notify.notified()).await;
                waited = true;
            }
        }
        "getFile" => {
            tokio::time::sleep(SLOW_FILE).await;
            json!({"file_path": "x"})
        }
        "createForumTopic" => json!({"message_thread_id": TOPIC, "name": body["name"]}),
        "sendMessage" | "sendDocument" | "sendPhoto" => {
            let mut f = fake.lock().await;
            f.next_msg += 1;
            json!({"message_id": 1000 + f.next_msg})
        }
        _ => json!(true),
    }
}

/// Minimal HTTP/1.1: JSON bodies in, {"ok":true,"result":...} out, keep-alive.
async fn serve(mut s: TcpStream, shared: Shared) {
    let mut buf = Vec::new();
    loop {
        let head_end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            let mut chunk = [0u8; 4096];
            match s.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let len: usize = head
            .lines()
            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
            .unwrap_or(0);
        while buf.len() < head_end + len {
            let mut chunk = [0u8; 4096];
            match s.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        let body: Value = serde_json::from_slice(&buf[head_end..head_end + len]).unwrap_or(Value::Null);
        buf.drain(..head_end + len);
        let path = head.split_whitespace().nth(1).unwrap_or_default().to_string();
        let method = path.rsplit('/').next().unwrap_or_default().to_string();
        let result = answer(&method, body, &shared).await;
        let out = json!({"ok": true, "result": result}).to_string();
        let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{out}", out.len());
        if s.write_all(resp.as_bytes()).await.is_err() {
            return;
        }
    }
}

async fn push(shared: &Shared, message: Value) {
    let mut f = shared.0.lock().await;
    f.next_update += 1;
    let id = f.next_update;
    f.updates.push_back(json!({"update_id": id, "message": message}));
    drop(f);
    shared.1.notify_waiters();
}

/// Waits for a call matching `pred`, returns its body.
async fn wait_call(shared: &Shared, pred: impl Fn(&str, &Value) -> bool) -> Value {
    for _ in 0..200 {
        if let Some((_, b)) = shared.0.lock().await.calls.iter().find(|(m, b)| pred(m, b)) {
            return b.clone();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("expected call never came; calls: {:?}", shared.0.lock().await.calls);
}

fn msg(from: i64, text: &str, topic: Option<i64>) -> Value {
    let mut m = json!({"message_id": rand_id(), "date": 1, "from": {"id": from}, "chat": {"id": OWNER, "type": "private"}, "text": text});
    if let Some(t) = topic {
        m["is_topic_message"] = json!(true);
        m["message_thread_id"] = json!(t);
    }
    m
}

fn rand_id() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos() as i64
}

/// `remoteagent setup` finds the owner from their first message; answering "n" to "Is that
/// you?" stops before anything is written or installed.
#[tokio::test]
async fn setup_finds_the_owner() {
    let shared: Shared = Default::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sh = shared.clone();
    tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            tokio::spawn(serve(s, sh.clone()));
        }
    });
    let mut first = msg(OWNER, "/start", None);
    first["from"]["first_name"] = json!("Ana");
    push(&shared, first).await;

    let home = std::env::temp_dir().join(format!("remoteagent-setup-{}", std::process::id()));
    let mut setup = Command::new(env!("CARGO_BIN_EXE_remoteagent"));
    setup
        .arg("setup")
        .env("REMOTEAGENT_HOME", &home)
        .env("TELEGRAM_API_URL", format!("http://127.0.0.1:{port}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = setup.spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"1\nTEST:TOKEN\nn\n").await.unwrap();
    let out = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output()).await.expect("setup hung").unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("Message received from: Ana") && text.contains(&format!("(id {OWNER})")), "{text}");
    assert!(!out.status.success(), "answering n must stop setup");
    assert!(!home.join("config.env").exists(), "nothing saved before the owner is confirmed");
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn telegram_daemon_and_session() {
    let shared: Shared = Default::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sh = shared.clone();
    tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            tokio::spawn(serve(s, sh.clone()));
        }
    });

    let home = std::env::temp_dir().join(format!("remoteagent-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("hub-off"), "").unwrap(); // no headless Claude in a test
    let pipe = format!(r"\\.\pipe\remoteagent-e2e-{}", std::process::id());
    let env = |c: &mut Command| {
        c.env("REMOTEAGENT_HOME", &home)
            .env("REMOTEAGENT_PIPE", &pipe)
            .env("REMOTEAGENT_TRANSPORT", "telegram")
            .env("TELEGRAM_BOT_TOKEN", "TEST")
            .env("TELEGRAM_OWNER_ID", OWNER.to_string())
            .env("TELEGRAM_API_URL", format!("http://127.0.0.1:{port}"))
            .env_remove("TELEGRAM_CHAT_ID");
    };

    let mut daemon = Command::new(env!("CARGO_BIN_EXE_remoteagent"));
    daemon.arg("daemon").stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    env(&mut daemon);
    let mut daemon = daemon.spawn().unwrap();
    wait_call(&shared, |m, _| m == "deleteWebhook").await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    // A session links up: it gets a topic and a silent "connected" notice there.
    let mut shim = Command::new(env!("CARGO_BIN_EXE_remoteagent"));
    shim.arg("mcp").env("CLAUDE_PROJECT_DIR", r"C:\x\Okun Web").stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true);
    env(&mut shim);
    let mut shim = shim.spawn().unwrap();
    let mut stdin = shim.stdin.take().unwrap();
    let mut out = BufReader::new(shim.stdout.take().unwrap()).lines();
    let topic = wait_call(&shared, |m, _| m == "createForumTopic").await;
    assert_eq!(topic["name"], "Claude · okun-web");
    let hello = wait_call(&shared, |m, b| m == "sendMessage" && b["text"].as_str().is_some_and(|t| t.contains("conectada"))).await;
    assert_eq!((hello["message_thread_id"].as_i64(), hello["disable_notification"].as_bool()), (Some(TOPIC), Some(true)));

    // A stranger is ignored; the owner's message in the topic reaches the session.
    push(&shared, msg(99, "soy otro", Some(TOPIC))).await;
    push(&shared, msg(OWNER, "hola sesión", Some(TOPIC))).await;
    let line = tokio::time::timeout(Duration::from_secs(20), out.next_line()).await.expect("no push to the session").unwrap().unwrap();
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["method"], "notifications/claude/channel");
    assert_eq!(v["params"]["content"], "hola sesión", "the stranger's message must never arrive");
    assert_eq!(v["params"]["meta"]["session"], "okun-web");

    // The session's reply goes to its topic and rings.
    stdin.write_all(format!("{}\n", json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})).as_bytes()).await.unwrap();
    let _ = out.next_line().await;
    stdin.write_all(format!("{}\n", json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"reply","arguments":{"text":"listo"}}})).as_bytes()).await.unwrap();
    let reply = wait_call(&shared, |m, b| m == "sendMessage" && b["text"] == "listo").await;
    assert_eq!((reply["message_thread_id"].as_i64(), reply["disable_notification"].as_bool()), (Some(TOPIC), Some(false)));

    // A slow file in the topic must not hold back the main chat (checked below).
    let mut file = msg(OWNER, "", Some(TOPIC));
    file.as_object_mut().unwrap().remove("text");
    file["document"] = json!({"file_id": "f1", "file_name": "a.txt"});
    file["caption"] = json!("mira esto");
    push(&shared, file).await;
    wait_call(&shared, |m, _| m == "getFile").await;
    let start = std::time::Instant::now();

    // The main chat is Claude Chat: switched off here, so the daemon says so there.
    push(&shared, msg(OWNER, "qué sesiones hay?", None)).await;
    let off = wait_call(&shared, |m, b| m == "sendMessage" && b["text"].as_str().is_some_and(|t| t.contains("apagado"))).await;
    assert!(off.get("message_thread_id").is_none());
    assert!(start.elapsed() < SLOW_FILE - Duration::from_secs(1), "one chat waited for another's file");
    let line = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let l = out.next_line().await.unwrap().unwrap();
            if l.contains("notifications/claude/channel") {
                break l;
            }
        }
    })
    .await
    .expect("the file never reached the session");
    assert!(line.contains("mira esto"), "{line}");

    // A stranger never got an answer of any kind.
    assert!(!shared.0.lock().await.calls.iter().any(|(_, b)| b["text"].as_str().is_some_and(|t| t.contains("soy otro"))));

    let _ = daemon.kill().await;
    let _ = shim.kill().await;
    let _ = std::fs::remove_dir_all(&home);
}
