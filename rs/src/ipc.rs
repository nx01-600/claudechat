//! Local link between the daemon and the per-session shims: a Windows named pipe carrying
//! one JSON message per line.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Msg {
    // shim -> daemon
    /// `hub`: the Claude Chat session. `pid`: its claude process (so the phone can close it).
    Hello {
        name: String,
        dir: String,
        #[serde(default)]
        hub: bool,
        #[serde(default)]
        pid: u32,
    },
    Reply { text: String },
    /// A small file to post inside the chat (images show as photos).
    File { path: String, caption: String },
    Perm { id: String, tool: String, desc: String, preview: String },
    /// The session typed a command into its own terminal: send its menu to the phone if one opens.
    WatchMenu,
    // `remoteagent start` -> daemon: a starting session shows a question ("trust" or "channels").
    Launch {
        name: String,
        dir: String,
        #[serde(default)]
        prompt: String,
    },
    // hub shim -> daemon, answered with Info
    Close { name: String },
    /// Type a command into a session's terminal (answered with Info).
    Type { name: String, text: String },
    /// The end of a session's terminal, or its open menu (answered with Info).
    Screen { name: String },
    /// Press keys ("down down enter", "2", "esc") in a session's terminal (answered with Info).
    Keys { name: String, keys: String },
    // hook -> daemon
    Hook { dir: String, text: String },
    // anyone -> daemon
    Quit,
    Status,
    // daemon -> shim / caller
    Assigned { name: String },
    Push { content: String, meta: Map<String, Value> },
    Verdict { id: String, allow: bool },
    Info { text: String },
}

pub fn pipe_name() -> String {
    if let Ok(p) = std::env::var("REMOTEAGENT_PIPE") {
        return p; // tests
    }
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
    format!(r"\\.\pipe\remoteagent-{user}")
}

pub fn encode(m: &Msg) -> String {
    let mut s = serde_json::to_string(m).expect("serializable");
    s.push('\n');
    s
}

pub fn decode(line: &str) -> Option<Msg> {
    serde_json::from_str(line).ok()
}

pub fn connect() -> std::io::Result<NamedPipeClient> {
    ClientOptions::new().open(pipe_name())
}

/// Send one message and, if `want_reply`, wait for one answer line. For short-lived callers
/// (hook, status, off).
pub async fn oneshot(m: &Msg, want_reply: bool) -> std::io::Result<Option<Msg>> {
    let pipe = connect()?;
    let (r, mut w) = tokio::io::split(pipe);
    w.write_all(encode(m).as_bytes()).await?;
    w.flush().await?;
    if !want_reply {
        return Ok(None);
    }
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await?;
    Ok(decode(&line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let msgs = [
            Msg::Hello { name: "okun".into(), dir: r"C:\x\okun".into(), hub: false, pid: 7 },
            Msg::Launch { name: "okun".into(), dir: "x".into(), prompt: "trust".into() },
            Msg::Verdict { id: "abcde".into(), allow: false },
            Msg::Push { content: "hola".into(), meta: Map::new() },
            Msg::Quit,
        ];
        for m in msgs {
            let line = encode(&m);
            assert!(line.ends_with('\n') && !line[..line.len() - 1].contains('\n'));
            assert_eq!(decode(line.trim()), Some(m));
        }
        assert_eq!(decode("{\"t\":\"nope\"}"), None);
    }
}
