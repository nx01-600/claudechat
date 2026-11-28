//! Install, turn on/off, and start the daemon in the background.
//!
//! "on" means: every `claude` started from PowerShell carries the claudechat channel (a profile
//! function adds the flags). The daemon is started on demand by the first session and exits a
//! minute after the last one closes. "off" undoes it.

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, bail};

use crate::paths;

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "claudechat";
const TRAY_VALUE: &str = "claudechat-tray";
const BEGIN: &str = "# >>> claudechat >>>";
const END: &str = "# <<< claudechat <<<";

#[cfg(windows)]
fn no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
}

/// Start `wallenv run -- claudechat daemon` detached, so it outlives the session that started it.
pub fn spawn_daemon() -> anyhow::Result<()> {
    let exe = if paths::bin().is_file() { paths::bin() } else { std::env::current_exe()? };
    let mut cmd = Command::new("wallenv");
    cmd.args(["run", "--"]).arg(&exe).arg("daemon").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    no_window(&mut cmd);
    if cmd.spawn().is_err() {
        // Breakaway is refused when the parent job forbids it; start without it.
        let mut cmd = Command::new("wallenv");
        cmd.args(["run", "--"]).arg(&exe).arg("daemon").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000 | 0x0000_0200);
        }
        cmd.spawn().context("starting wallenv")?;
    }
    Ok(())
}

fn powershell(script: &str) -> anyhow::Result<String> {
    let out = Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", script]).output()?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The PowerShell function that makes every interactive `claude` carry the channel flags.
pub fn profile_block() -> String {
    format!(
        r#"{BEGIN}
# Added by `claudechat on`, removed by `claudechat off`. Adds the claudechat (and claudeconnect)
# channels to interactive Claude Code sessions. Flags go last: they take several values.
function claude {{
    $exe = (Get-Command claude -CommandType Application | Select-Object -First 1).Source
    $pass = @('mcp','config','doctor','update','install','-p','--print','-v','--version','-h','--help')
    if ($args | Where-Object {{ $pass -contains $_ }}) {{ & $exe @args; return }}
    $env:CLAUDECONNECT_CHANNEL = '1'
    $extra = @()
    $chan = @('server:claudeconnect')
    if (-not (Test-Path "$HOME\.claudechat\off")) {{
        $extra = @('--mcp-config', "$HOME\.claudechat\mcp.json", '--settings', "$HOME\.claudechat\settings.json")
        $chan = @('server:claudechat') + $chan
    }}
    # Accepts the development-channels notice for you (trust questions stay yours).
    Start-Process -WindowStyle Hidden -FilePath "$HOME\.claudechat\bin\claudechat.exe" -ArgumentList 'accept', $PID
    & $exe @args @extra --dangerously-load-development-channels @chan
}}
{END}"#
    )
}

/// Replace (or remove, if `block` is None) the claudechat block in a profile's text.
pub fn edit_profile(text: &str, block: Option<&str>) -> String {
    let mut out = match (text.find(BEGIN), text.find(END)) {
        (Some(a), Some(b)) if b > a => format!("{}{}", &text[..a], &text[b + END.len()..]),
        _ => text.to_string(),
    };
    out = out.trim_end().to_string();
    if let Some(b) = block {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(b);
    }
    out.push('\n');
    out
}

fn profiles() -> Vec<std::path::PathBuf> {
    let mut v = vec![];
    if let Ok(p) = powershell("$PROFILE.CurrentUserCurrentHost") {
        v.push(p.into());
    }
    if Command::new("pwsh").arg("-v").output().is_ok() {
        if let Ok(out) = Command::new("pwsh").args(["-NoProfile", "-Command", "$PROFILE.CurrentUserCurrentHost"]).output() {
            v.push(String::from_utf8_lossy(&out.stdout).trim().into());
        }
    }
    v
}

fn write_profiles(block: Option<&str>) -> anyhow::Result<()> {
    for p in profiles() {
        let text = std::fs::read_to_string(&p).unwrap_or_default();
        if block.is_none() && !text.contains(BEGIN) {
            continue;
        }
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&p, edit_profile(&text, block))?;
        println!("[ok] {} {}", if block.is_some() { "updated" } else { "cleaned" }, p.display());
    }
    Ok(())
}

fn write_configs(exe: &Path) -> anyhow::Result<()> {
    let exe = exe.to_string_lossy();
    let mcp = serde_json::json!({"mcpServers": {"claudechat": {"command": exe, "args": ["mcp"]}}});
    std::fs::write(paths::home().join("mcp.json"), serde_json::to_string_pretty(&mcp)?)?;
    let hook = format!("\"{exe}\" hook");
    let settings = serde_json::json!({"hooks": {"Notification": [
        {"matcher": "idle_prompt", "hooks": [{"type": "command", "command": hook, "timeout": 5}]}
    ]}});
    std::fs::write(paths::home().join("settings.json"), serde_json::to_string_pretty(&settings)?)?;
    Ok(())
}

/// Copy this exe to ~/.claudechat/bin. A running copy is renamed aside first (Windows locks it).
pub fn install() -> anyhow::Result<()> {
    let src = std::env::current_exe()?;
    let dst = paths::bin();
    std::fs::create_dir_all(dst.parent().unwrap())?;
    if src != dst {
        if dst.exists() {
            // Old copies may still be running (open sessions): give each a unique name and
            // delete the ones no longer in use.
            let dir = dst.parent().unwrap();
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if e.file_name().to_string_lossy().starts_with("claudechat.old") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let old = dir.join(format!("claudechat.old-{stamp}.exe"));
            std::fs::rename(&dst, &old).context("moving the old claudechat.exe aside")?;
        }
        std::fs::copy(&src, &dst)?;
        let tray_src = src.with_file_name("claudechat-tray.exe");
        if tray_src.is_file() {
            // A running tray locks its exe: move it aside like the main one.
            let t = tray_exe();
            if t.exists() {
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                std::fs::rename(&t, t.with_file_name(format!("claudechat.old-tray-{stamp}.exe")))?;
            }
            std::fs::copy(&tray_src, &t)?;
        }
    }
    write_configs(&dst)?;
    println!("[ok] installed {}", dst.display());
    if let Err(e) = tray_setup() {
        println!("[warn] claudechat-tray: {e:#}");
    }
    ensure_on_path(dst.parent().unwrap())?;
    Ok(())
}

/// Add the bin folder to the user PATH so `claudechat` works from any new terminal.
fn ensure_on_path(dir: &Path) -> anyhow::Result<()> {
    let d = dir.display();
    let script = format!(
        "$p=[Environment]::GetEnvironmentVariable('Path','User'); if (-not (($p -split ';') -contains '{d}')) {{ [Environment]::SetEnvironmentVariable('Path', ($(if ($p) {{ \"$p;\" }}) + '{d}'), 'User'); 'added' }}"
    );
    if powershell(&script)? == "added" {
        println!("[ok] added {d} to your PATH (open a new terminal)");
    }
    Ok(())
}

fn tray_exe() -> std::path::PathBuf {
    paths::bin().with_file_name("claudechat-tray.exe")
}

/// The tray icon: starts with Windows, and "Claude Chat" shortcuts on the desktop and in the
/// Start menu open it.
fn tray_setup() -> anyhow::Result<()> {
    let t = tray_exe();
    let e = t.display();
    let script = format!(
        "$w=New-Object -ComObject WScript.Shell; foreach($d in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs'))){{ $s=$w.CreateShortcut((Join-Path $d 'Claude Chat.lnk')); $s.TargetPath='{e}'; $s.Description='Claude Chat (claudechat) en la bandeja'; $s.Save() }}"
    );
    powershell(&script)?;
    let run = format!("\"{e}\"");
    Command::new("reg").args(["add", RUN_KEY, "/v", TRAY_VALUE, "/t", "REG_SZ", "/d", &run, "/f"]).output()?;
    // Start it now if it is not running (it allows one copy).
    Command::new(&t).spawn()?;
    println!("[ok] claudechat-tray: icon in the notification area, starts with Windows, shortcut Claude Chat");
    Ok(())
}

/// `claudechat hub on|off`: the same switch as the tray icon.
pub fn hub(arg: Option<&str>) -> anyhow::Result<()> {
    match arg {
        Some("on") => {
            crate::hub::set_on(true)?;
            if crate::ipc::connect().is_err() {
                spawn_daemon()?;
            }
            println!("Claude Chat is on (it starts within seconds).");
        }
        Some("off") => {
            crate::hub::set_on(false)?;
            println!("Claude Chat is off.");
        }
        _ => println!("Claude Chat is {}. Use: claudechat hub on|off", if crate::hub::is_on() { "on" } else { "off" }),
    }
    Ok(())
}

pub async fn on() -> anyhow::Result<()> {
    install()?;
    // Older versions started at Windows login; the daemon now follows the sessions instead.
    let _ = Command::new("reg").args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]).output();
    let _ = std::fs::remove_file(paths::off_file());
    write_profiles(Some(&profile_block()))?;
    println!("claudechat is ON. Open a new PowerShell window and run `claude` as usual: it starts with the first session and stops a minute after the last one.");
    Ok(())
}

pub async fn off() -> anyhow::Result<()> {
    std::fs::create_dir_all(paths::home())?;
    std::fs::write(paths::off_file(), "")?;
    let _ = Command::new("reg").args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]).output();
    let _ = Command::new("reg").args(["delete", RUN_KEY, "/v", TRAY_VALUE, "/f"]).output();
    let _ = Command::new("taskkill").args(["/IM", "claudechat-tray.exe", "/F"]).output();
    write_profiles(None)?;
    let _ = crate::ipc::oneshot(&crate::ipc::Msg::Quit, false).await;
    println!("claudechat is OFF. New `claude` sessions start without it.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_edit_is_idempotent_and_removable() {
        let base = "Set-Alias ll ls\n";
        let once = edit_profile(base, Some("# >>> claudechat >>>\nX\n# <<< claudechat <<<"));
        let twice = edit_profile(&once, Some("# >>> claudechat >>>\nX\n# <<< claudechat <<<"));
        assert_eq!(once, twice);
        assert!(once.starts_with("Set-Alias ll ls"));
        assert_eq!(edit_profile(&once, None), base);
        assert!(profile_block().contains("--dangerously-load-development-channels @chan"));
    }
}
