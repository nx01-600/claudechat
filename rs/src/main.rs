#![recursion_limit = "256"]
//! remoteagent: talk to your Claude Code sessions from your phone through Telegram or Matrix.

mod chat;
mod daemon;
mod drive;
mod hub;
mod ipc;
mod launch;
mod matrix;
mod mcp;
mod migrate;
mod paths;
mod router;
mod setup;
mod stt;
mod telegram;

use std::io::Read;
use std::time::Duration;

const HELP: &str = "remoteagent - Claude Code sessions in your phone (Telegram, or Matrix / Element X)

  remoteagent setup    first-time setup: pick the chat app, enter the bot's details, install, turn on
  remoteagent doctor   check what is set up and what is missing
  remoteagent on       install and add the channel to every `claude` (PowerShell)
  remoteagent off      undo `on` and stop the daemon
  remoteagent hub on|off  turn Claude Chat (the background session the phone talks to) on or off
                      (same as the remoteagent-tray icon)
  remoteagent status   is the daemon running, which sessions are online
  remoteagent install  copy this build to ~/.remoteagent/bin and refresh its configs
  remoteagent restart  stop the daemon; open sessions start the new build within seconds

Used internally:
  remoteagent daemon   the chat bridge, alive while sessions are open
  remoteagent spawn-daemon  start the daemon in the background (wallenv or config.env)
  remoteagent mcp      the channel server Claude Code starts in each session
  remoteagent start    run claude (-c / -r id) with the channels, accepting the startup questions
  remoteagent accept   accept the development-channels notice in the console of <pid> (the
                      PowerShell `claude` function runs it in the background)
  remoteagent type     type text + Enter into a session's terminal (phone messages starting with /)
  remoteagent keys     press keys in a session's terminal (`keys <pid> down down enter`, menus)
  remoteagent screen   print the visible text of a session's terminal (`screen <pid>`)
  remoteagent answer   answer the open menu as the phone does (`answer <pid> 2`, `answer <pid> ab enter`)
  remoteagent watch    what the phone gets after a command: the menu, or a panel (/usage) then closed
  remoteagent hook     Notification hook: forwards \"Claude is waiting\" to the phone";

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
                println!("remoteagent is OFF");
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
        "start" => launch::start(std::env::args().skip(2).collect()).await,
        "accept" => {
            let pid: u32 = std::env::args().nth(2).and_then(|p| p.parse().ok()).ok_or_else(|| anyhow::anyhow!("usage: remoteagent accept <pid>"))?;
            launch::accept_startup(pid, false).await;
            Ok(())
        }
        "hub" => setup::hub(std::env::args().nth(2).as_deref()),
        "type" => {
            let pid: u32 = std::env::args().nth(2).and_then(|p| p.parse().ok()).ok_or_else(|| anyhow::anyhow!("usage: remoteagent type <pid> <text>"))?;
            launch::type_into(pid, &std::env::args().nth(3).unwrap_or_default())
        }
        "keys" | "screen" => {
            let pid: u32 = std::env::args().nth(2).and_then(|p| p.parse().ok()).ok_or_else(|| anyhow::anyhow!("usage: remoteagent {cmd} <pid>"))?;
            if cmd == "keys" {
                return launch::keys_into(pid, &std::env::args().skip(3).collect::<Vec<_>>().join(" "));
            }
            let s = launch::read_screen(pid)?;
            print!("{s}");
            Ok(())
        }
        "answer" => {
            let pid: u32 = std::env::args().nth(2).and_then(|p| p.parse().ok()).ok_or_else(|| anyhow::anyhow!("usage: remoteagent answer <pid> <2 | ab ab enter | esc>"))?;
            let text = std::env::args().skip(3).collect::<Vec<_>>().join(" ");
            let input = launch::parse_input(&text).ok_or_else(|| anyhow::anyhow!("not a menu answer: {text}"))?;
            println!("{}", launch::act(pid, input).await?);
            Ok(())
        }
        "watch" => {
            let pid: u32 = std::env::args().nth(2).and_then(|p| p.parse().ok()).ok_or_else(|| anyhow::anyhow!("usage: remoteagent watch <pid>"))?;
            println!("{}", launch::watch_menu(pid).await.unwrap_or_else(|| "no menu or panel within a minute".into()));
            Ok(())
        }
        "transcribe" => {
            let file = std::env::args().nth(2).unwrap_or_default();
            let t = std::time::Instant::now();
            println!("{}\n({} ms)", stt::Stt::new().transcribe(file.as_ref(), &[])?, t.elapsed().as_millis());
            Ok(())
        }
        "on" => setup::on().await,
        "off" => setup::off().await,
        "install" => setup::install(),
        "setup" => setup::wizard().await,
        "doctor" => setup::doctor().await,
        "spawn-daemon" => setup::spawn_daemon(),
        "" | "help" | "-h" | "--help" => {
            println!("{HELP}");
            Ok(())
        }
        other => {
            let known = ["setup", "doctor", "on", "off", "hub", "status", "install", "restart", "help"];
            match router::suggest(other, &known) {
                Some(s) => eprintln!("Unknown command `{other}`. Did you mean `remoteagent {s}`?"),
                None => eprintln!("Unknown command `{other}`. Run `remoteagent help` to see the commands."),
            }
            std::process::exit(2);
        }
    }
}
