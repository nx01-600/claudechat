#![recursion_limit = "256"]
//! claudechat: talk to your Claude Code sessions from your phone through Matrix.

mod daemon;
mod drive;
mod ipc;
mod mcp;
mod paths;
mod router;
mod setup;

use std::io::Read;
use std::time::Duration;

const HELP: &str = "claudechat - Claude Code sessions in your phone (Matrix / Element X)

  claudechat on       install and add the channel to every `claude` (PowerShell)
  claudechat off      undo `on` and stop the daemon
  claudechat status   is the daemon running, which sessions are online
  claudechat install  copy this build to ~/.claudechat/bin and refresh its configs
  claudechat restart  stop the daemon; open sessions start the new build within seconds

Used internally:
  claudechat daemon   the Matrix bridge, alive while sessions are open (run through `wallenv run --`)
  claudechat mcp      the channel server Claude Code starts in each session
  claudechat hook     Notification hook: forwards \"Claude is waiting\" to the phone";

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    match cmd.as_str() {
        "daemon" => {
            daemon::check_env()?;
            daemon::run().await
        }
        "mcp" => mcp::run().await,
        "hook" => {
            // Never block Claude Code: read the payload, try once, give up quickly.
            let mut input = String::new();
            let _ = std::io::stdin().read_to_string(&mut input);
            let v: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
            let text = v["message"].as_str().unwrap_or("Claude está esperando tu respuesta.").to_string();
            let dir = mcp::session_dir().to_string_lossy().to_string();
            let msg = ipc::Msg::Hook { dir, text };
            let _ = tokio::time::timeout(Duration::from_secs(2), ipc::oneshot(&msg, false)).await;
            Ok(())
        }
        "status" => {
            if paths::is_off() {
                println!("claudechat is OFF");
            }
            match tokio::time::timeout(Duration::from_secs(3), ipc::oneshot(&ipc::Msg::Status, true)).await {
                Ok(Ok(Some(ipc::Msg::Info { text }))) => println!("daemon: {text}"),
                _ => println!("daemon: not running (log: {})", paths::log().display()),
            }
            Ok(())
        }
        "restart" => {
            let _ = ipc::oneshot(&ipc::Msg::Quit, false).await;
            println!("daemon stopped; open sessions restart it within seconds");
            Ok(())
        }
        "on" => setup::on().await,
        "off" => setup::off().await,
        "install" => setup::install(),
        _ => {
            println!("{HELP}");
            Ok(())
        }
    }
}
