//! remoteagent was called claudechat up to 0.2.1. The first `install` after the rename moves that
//! install over: the login, the chats and the settings stay, and nothing is asked again.

use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::Context;

use crate::{paths, setup};

const OLD_BEGIN: &str = "# >>> claudechat >>>";
const OLD_END: &str = "# <<< claudechat <<<";
/// Left in the old folder once it is done.
const DONE: &str = "moved-to-remoteagent";

/// What moves. `store` goes first: Windows refuses to move it while the old daemon has it open, and
/// then nothing else has been touched. Moved, never copied: two daemons on one encrypted device
/// would break its keys.
const DATA: [&str; 9] = ["store", "session.json", "rooms.json", "rooms-telegram.json", "config.env", "models", "hub", "hub-off", "inbox"];

pub fn run() -> anyhow::Result<()> {
    let old = dirs::home_dir().unwrap_or_default().join(".claudechat");
    // A relocated data folder has nothing to do with the old default one.
    if std::env::var_os("REMOTEAGENT_HOME").is_some() || !old.is_dir() || old.join(DONE).exists() {
        return Ok(());
    }
    println!("Moving your claudechat install to remoteagent...");
    let was_off = old.join("off").exists();
    // "off" also keeps the open sessions, which still run the old exe, from starting it again.
    std::fs::write(old.join("off"), "")?;
    let _ = Command::new("taskkill").args(["/IM", "claudechat-tray.exe", "/F"]).output();
    stop_old_daemon();
    if let Err(e) = move_data(&old, &paths::home()) {
        if !was_off {
            let _ = std::fs::remove_file(old.join("off"));
        }
        return Err(e.context("moving ~/.claudechat to ~/.remoteagent (close your Claude Code sessions and try again)"));
    }
    if was_off {
        std::fs::write(paths::off_file(), "")?;
    }
    for v in ["claudechat", "claudechat-tray"] {
        let _ = Command::new("reg").args(["delete", setup::RUN_KEY, "/v", v, "/f"]).output();
    }
    let bin = old.join("bin");
    let script = format!(
        "$p=[Environment]::GetEnvironmentVariable('Path','User'); [Environment]::SetEnvironmentVariable('Path', (($p -split ';' | Where-Object {{ $_ -ne '{}' }}) -join ';'), 'User')",
        bin.display()
    );
    if let Err(e) = setup::powershell(&script) {
        println!("[warn] {} is still on your PATH: {e:#}", bin.display());
    }
    for p in setup::profiles() {
        let text = std::fs::read_to_string(&p).unwrap_or_default();
        if text.contains(OLD_BEGIN) {
            let block = setup::profile_block();
            std::fs::write(&p, setup::edit_profile(&setup::cut_block(&text, OLD_BEGIN, OLD_END), Some(&block)))?;
            println!("[ok] updated {}", p.display());
        }
    }
    std::fs::write(old.join(DONE), "remoteagent replaced claudechat. Once no session from before the change is open, this folder can be deleted.\n")?;
    println!("[ok] moved. Close and reopen your Claude Code sessions to get them back on the phone.");
    Ok(())
}

/// Ask the old daemon to quit and wait until its pipe is gone.
fn stop_old_daemon() {
    let pipe = format!(r"\\.\pipe\claudechat-{}", std::env::var("USERNAME").unwrap_or_else(|_| "user".into()));
    for i in 0..30 {
        let Ok(mut p) = std::fs::OpenOptions::new().read(true).write(true).open(&pipe) else { break };
        if i == 0 {
            let _ = p.write_all(b"{\"t\":\"quit\"}\n");
        }
        drop(p);
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn move_data(old: &Path, new: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(new)?;
    for name in DATA {
        let (from, to) = (old.join(name), new.join(name));
        if !from.exists() || to.exists() {
            continue;
        }
        // The old process may hold its files a moment longer than its pipe.
        let mut tries = 0;
        while let Err(e) = std::fs::rename(&from, &to) {
            tries += 1;
            if tries >= 20 {
                return Err(e).with_context(|| name.to_string());
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    let config = new.join("config.env");
    if let Ok(text) = std::fs::read_to_string(&config) {
        std::fs::write(&config, text.replace("CLAUDECHAT_", "REMOTEAGENT_"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_an_old_install() {
        let base = std::env::temp_dir().join(format!("remoteagent-migrate-{}", std::process::id()));
        let (old, new) = (base.join("old"), base.join("new"));
        std::fs::create_dir_all(old.join("store")).unwrap();
        std::fs::write(old.join("store").join("a.sqlite3"), "keys").unwrap();
        std::fs::write(old.join("rooms.json"), "{}").unwrap();
        std::fs::write(old.join("config.env"), "CLAUDECHAT_TRANSPORT=telegram\nTELEGRAM_OWNER_ID=42\n").unwrap();
        std::fs::write(old.join("daemon.log"), "x").unwrap();
        move_data(&old, &new).unwrap();
        assert_eq!(std::fs::read_to_string(new.join("store").join("a.sqlite3")).unwrap(), "keys");
        assert!(!old.join("store").exists(), "moved, not copied");
        assert!(new.join("rooms.json").exists() && !new.join("daemon.log").exists());
        let config = std::fs::read_to_string(new.join("config.env")).unwrap();
        assert_eq!(config, "REMOTEAGENT_TRANSPORT=telegram\nTELEGRAM_OWNER_ID=42\n");
        // A second run finds nothing to move and overwrites nothing.
        std::fs::write(old.join("rooms.json"), "older").unwrap();
        move_data(&old, &new).unwrap();
        assert_eq!(std::fs::read_to_string(new.join("rooms.json")).unwrap(), "{}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn old_profile_block_is_replaced() {
        let text = format!("Set-Alias ll ls\n\n{OLD_BEGIN}\nfunction claude {{}}\n{OLD_END}\n");
        let new = setup::edit_profile(&setup::cut_block(&text, OLD_BEGIN, OLD_END), Some(&setup::profile_block()));
        assert!(new.starts_with("Set-Alias ll ls\n") && !new.contains("claudechat") && new.contains("server:remoteagent"));
    }
}
