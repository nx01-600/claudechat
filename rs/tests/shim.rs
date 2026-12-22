//! End-to-end check of the per-session shim against a fake daemon on a private pipe.

use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::ServerOptions;
use tokio::process::Command;

#[tokio::test]
async fn shim_talks_to_daemon() {
    let pipe = format!(r"\\.\pipe\remoteagent-test-{}", std::process::id());
    let server = ServerOptions::new().first_pipe_instance(true).create(&pipe).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_remoteagent"))
        .arg("mcp")
        .env("REMOTEAGENT_PIPE", &pipe)
        .env("CLAUDE_PROJECT_DIR", r"C:\x\Okun Web")
        // Leaked from the hub (a Warp it started): must not turn a session into the hub.
        .env("REMOTEAGENT_HUB", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap()).lines();

    // Daemon side: the shim says hello with its folder name.
    tokio::time::timeout(Duration::from_secs(10), server.connect()).await.unwrap().unwrap();
    let (r, mut w) = tokio::io::split(server);
    let mut from_shim = BufReader::new(r).lines();
    let hello: Value = serde_json::from_str(&from_shim.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(hello["t"], "hello");
    assert_eq!(hello["name"], "okun-web");

    // MCP side: initialize declares the channel capabilities.
    let send = |v: Value| format!("{v}\n");
    stdin.write_all(send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})).as_bytes()).await.unwrap();
    let init: Value = serde_json::from_str(&out.next_line().await.unwrap().unwrap()).unwrap();
    assert!(init["result"]["capabilities"]["experimental"]["claude/channel"].is_object());
    assert!(init["result"]["capabilities"]["experimental"]["claude/channel/permission"].is_object());

    // reply tool reaches the daemon.
    stdin.write_all(send(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"reply","arguments":{"text":"listo"}}})).as_bytes()).await.unwrap();
    let res: Value = serde_json::from_str(&out.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(res["id"], 2);
    assert!(res["result"]["isError"].is_null(), "{res}");
    let reply: Value = serde_json::from_str(&from_shim.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(reply, json!({"t":"reply","text":"listo"}));

    // permission requests are forwarded.
    stdin.write_all(send(json!({"jsonrpc":"2.0","method":"notifications/claude/channel/permission_request","params":{"request_id":"abcde","tool_name":"Bash","description":"run ls","input_preview":"ls"}})).as_bytes()).await.unwrap();
    let perm: Value = serde_json::from_str(&from_shim.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(perm["t"], "perm");
    assert_eq!(perm["id"], "abcde");

    // daemon pushes become channel notifications; verdicts become permission notifications.
    w.write_all(b"{\"t\":\"push\",\"content\":\"hola\",\"meta\":{\"session\":\"okun-web\"}}\n").await.unwrap();
    w.write_all(b"{\"t\":\"verdict\",\"id\":\"abcde\",\"allow\":true}\n").await.unwrap();
    w.flush().await.unwrap();
    let push: Value = serde_json::from_str(&out.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(push["method"], "notifications/claude/channel");
    assert_eq!(push["params"]["content"], "hola");
    let verdict: Value = serde_json::from_str(&out.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(verdict["method"], "notifications/claude/channel/permission");
    assert_eq!(verdict["params"], json!({"request_id":"abcde","behavior":"allow"}));

    child.kill().await.unwrap();
}
