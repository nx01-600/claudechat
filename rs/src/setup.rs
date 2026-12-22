//! Install, turn on/off, and start the daemon in the background.
//!
//! "on" means: every `claude` started from PowerShell carries the remoteagent channel (a profile
//! function adds the flags). The daemon is started on demand by the first session and exits a
//! minute after the last one closes. "off" undoes it.

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, bail};

use crate::paths;

pub const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "remoteagent";
const TRAY_VALUE: &str = "remoteagent-tray";
const BEGIN: &str = "# >>> remoteagent >>>";
const END: &str = "# <<< remoteagent <<<";

#[cfg(windows)]
fn no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
}

/// How to start the daemon: through `wallenv run --` when its secrets live in wallenv (no
/// config.env and wallenv installed), otherwise directly (it reads config.env itself).
fn daemon_command(exe: &Path) -> Command {
    let mut cmd = if !paths::config_file().is_file() && paths::which("wallenv").is_some() {
        let mut c = Command::new("wallenv");
        c.args(["run", "--"]).arg(exe);
        c
    } else {
        Command::new(exe)
    };
    cmd.arg("daemon").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd
}

/// Start the daemon detached, so it outlives the session that started it.
pub fn spawn_daemon() -> anyhow::Result<()> {
    let exe = if paths::bin().is_file() { paths::bin() } else { std::env::current_exe()? };
    let mut cmd = daemon_command(&exe);
    #[cfg(windows)]
    no_window(&mut cmd);
    if cmd.spawn().is_err() {
        // Breakaway is refused when the parent job forbids it; start without it.
        let mut cmd = daemon_command(&exe);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000 | 0x0000_0200);
        }
        cmd.spawn().context("starting the remoteagent daemon")?;
    }
    Ok(())
}

pub fn powershell(script: &str) -> anyhow::Result<String> {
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
# Added by `remoteagent on`, removed by `remoteagent off`. Adds the remoteagent (and claudeconnect)
# channels to interactive Claude Code sessions. Flags go last: they take several values.
function claude {{
    $exe = (Get-Command claude -CommandType Application | Select-Object -First 1).Source
    $pass = @('mcp','config','doctor','update','install','-p','--print','-v','--version','-h','--help')
    if ($args | Where-Object {{ $pass -contains $_ }}) {{ & $exe @args; return }}
    $extra = @()
    $chan = @()
    if (Get-Command claudeconnect -ErrorAction SilentlyContinue) {{
        $env:CLAUDECONNECT_CHANNEL = '1'
        $chan = @('server:claudeconnect')
    }}
    if (-not (Test-Path "$HOME\.remoteagent\off")) {{
        $extra = @('--mcp-config', "$HOME\.remoteagent\mcp.json", '--settings', "$HOME\.remoteagent\settings.json")
        $chan = @('server:remoteagent') + $chan
    }}
    # Accepts the development-channels notice for you (trust questions stay yours).
    Start-Process -WindowStyle Hidden -FilePath "$HOME\.remoteagent\bin\remoteagent.exe" -ArgumentList 'accept', $PID
    & $exe @args @extra --dangerously-load-development-channels @chan
}}
{END}"#
    )
}

/// `text` without what lies between the marks `begin` and `end`.
pub fn cut_block(text: &str, begin: &str, end: &str) -> String {
    match (text.find(begin), text.find(end)) {
        (Some(a), Some(b)) if b > a => format!("{}{}", &text[..a], &text[b + end.len()..]),
        _ => text.to_string(),
    }
}

/// Replace (or remove, if `block` is None) the remoteagent block in a profile's text.
pub fn edit_profile(text: &str, block: Option<&str>) -> String {
    let mut out = cut_block(text, BEGIN, END).trim_end().to_string();
    if let Some(b) = block {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(b);
    }
    out.push('\n');
    out
}

pub fn profiles() -> Vec<std::path::PathBuf> {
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
    let list = profiles();
    if list.is_empty() && block.is_some() {
        println!("[warn] could not find your PowerShell profile: `claude` will start without the phone channel. Run `powershell -c $PROFILE` to check PowerShell works, then `remoteagent on` again.");
    }
    for p in list {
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
    let mcp = serde_json::json!({"mcpServers": {"remoteagent": {"command": exe, "args": ["mcp"]}}});
    std::fs::write(paths::home().join("mcp.json"), serde_json::to_string_pretty(&mcp)?)?;
    let hook = format!("\"{exe}\" hook");
    let settings = serde_json::json!({"hooks": {"Notification": [
        {"matcher": "idle_prompt", "hooks": [{"type": "command", "command": hook, "timeout": 5}]}
    ]}});
    std::fs::write(paths::home().join("settings.json"), serde_json::to_string_pretty(&settings)?)?;
    Ok(())
}

/// Copy this exe to ~/.remoteagent/bin. A running copy is renamed aside first (Windows locks it).
pub fn install() -> anyhow::Result<()> {
    crate::migrate::run()?;
    let src = std::env::current_exe()?;
    let dst = paths::bin();
    std::fs::create_dir_all(dst.parent().unwrap())?;
    if src != dst {
        if dst.exists() {
            // Old copies may still be running (open sessions): give each a unique name and
            // delete the ones no longer in use.
            let dir = dst.parent().unwrap();
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if e.file_name().to_string_lossy().starts_with("remoteagent.old") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let old = dir.join(format!("remoteagent.old-{stamp}.exe"));
            std::fs::rename(&dst, &old).context("moving the old remoteagent.exe aside")?;
        }
        std::fs::copy(&src, &dst)?;
        let tray_src = src.with_file_name("remoteagent-tray.exe");
        if tray_src.is_file() {
            // A running tray locks its exe: move it aside like the main one.
            let t = tray_exe();
            if t.exists() {
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                std::fs::rename(&t, t.with_file_name(format!("remoteagent.old-tray-{stamp}.exe")))?;
            }
            std::fs::copy(&tray_src, &t)?;
        }
        // The release zip carries the Visual C++ runtime next to the exe, so PCs without the
        // redistributable can run it. Once copied they are in use: never overwritten.
        for dll in ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"] {
            let (from, to) = (src.with_file_name(dll), dst.with_file_name(dll));
            if from.is_file() && !to.exists() {
                std::fs::copy(&from, &to)?;
            }
        }
    }
    // A zip from the browser marks its files as downloaded; copies keep the mark, and the tray
    // shortcut would then show a SmartScreen warning. Drop it from our own copies.
    for f in std::fs::read_dir(dst.parent().unwrap()).into_iter().flatten().flatten() {
        let _ = std::fs::remove_file(format!("{}:Zone.Identifier", f.path().display()));
    }
    write_configs(&dst)?;
    println!("[ok] installed {}", dst.display());
    if let Err(e) = tray_setup() {
        println!("[warn] remoteagent-tray: {e:#}");
    }
    ensure_on_path(dst.parent().unwrap())?;
    Ok(())
}

/// Add the bin folder to the user PATH so `remoteagent` works from any new terminal.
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
    paths::bin().with_file_name("remoteagent-tray.exe")
}

/// The tray icon: starts with Windows, and "Claude Chat" shortcuts on the desktop and in the
/// Start menu open it.
fn tray_setup() -> anyhow::Result<()> {
    let t = tray_exe();
    let e = t.display();
    let script = format!(
        "$w=New-Object -ComObject WScript.Shell; foreach($d in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs'))){{ $s=$w.CreateShortcut((Join-Path $d 'Claude Chat.lnk')); $s.TargetPath='{e}'; $s.Description='Claude Chat (remoteagent) en la bandeja'; $s.Save() }}"
    );
    powershell(&script)?;
    let run = format!("\"{e}\"");
    Command::new("reg").args(["add", RUN_KEY, "/v", TRAY_VALUE, "/t", "REG_SZ", "/d", &run, "/f"]).output()?;
    // Start it now if it is not running (it allows one copy).
    Command::new(&t).spawn()?;
    println!("[ok] remoteagent-tray: icon in the notification area, starts with Windows, shortcut Claude Chat");
    Ok(())
}

/// `remoteagent hub on|off`: the same switch as the tray icon.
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
        _ => println!("Claude Chat is {}. Use: remoteagent hub on|off", if crate::hub::is_on() { "on" } else { "off" }),
    }
    Ok(())
}

/// Restricted / AllSigned policies skip the profile, so `claude` would start without the channel.
fn profiles_can_run() -> bool {
    !matches!(powershell("Get-ExecutionPolicy").as_deref(), Ok("Restricted") | Ok("AllSigned"))
}

pub async fn on() -> anyhow::Result<()> {
    install()?;
    if !profiles_can_run() {
        println!("[warn] PowerShell does not run profiles on this PC, so `claude` would start without the phone channel. Fix: Set-ExecutionPolicy -Scope CurrentUser RemoteSigned");
    }
    // Older versions started at Windows login; the daemon now follows the sessions instead.
    let _ = Command::new("reg").args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]).output();
    let _ = std::fs::remove_file(paths::off_file());
    write_profiles(Some(&profile_block()))?;
    println!("remoteagent is ON. Open a new PowerShell window and run `claude` as usual: it starts with the first session and stops a minute after the last one.");
    Ok(())
}

pub async fn off() -> anyhow::Result<()> {
    std::fs::create_dir_all(paths::home())?;
    std::fs::write(paths::off_file(), "")?;
    let _ = Command::new("reg").args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]).output();
    let _ = Command::new("reg").args(["delete", RUN_KEY, "/v", TRAY_VALUE, "/f"]).output();
    let _ = Command::new("taskkill").args(["/IM", "remoteagent-tray.exe", "/F"]).output();
    write_profiles(None)?;
    let _ = crate::ipc::oneshot(&crate::ipc::Msg::Quit, false).await;
    println!("remoteagent is OFF. New `claude` sessions start without it.");
    Ok(())
}

fn ask(q: &str, default: Option<&str>) -> String {
    use std::io::Write;
    loop {
        match default {
            Some(d) if !d.is_empty() => print!("{q} [{d}]: "),
            _ => print!("{q}: "),
        }
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
            return default.unwrap_or_default().to_string();
        }
        let v = line.trim();
        if !v.is_empty() {
            return v.to_string();
        }
        if let Some(d) = default {
            return d.to_string();
        }
    }
}

/// Merge settings into config.env, keeping the other lines.
pub fn merge_config(text: &str, set: &[(&str, String)]) -> String {
    let mut out: Vec<String> = text
        .lines()
        .filter(|l| !set.iter().any(|(k, _)| l.trim().split_once('=').is_some_and(|(lk, _)| lk.trim() == *k)))
        .map(str::to_string)
        .collect();
    if out.is_empty() {
        out.push("# remoteagent settings (written by `remoteagent setup`). Keep this file private.".into());
    }
    out.extend(set.iter().map(|(k, v)| format!("{k}={v}")));
    out.join("\n") + "\n"
}

fn save_config(set: &[(&str, String)]) -> anyhow::Result<()> {
    std::fs::create_dir_all(paths::home())?;
    let text = std::fs::read_to_string(paths::config_file()).unwrap_or_default();
    std::fs::write(paths::config_file(), merge_config(&text, set))?;
    println!("[ok] saved {}", paths::config_file().display());
    Ok(())
}

/// `remoteagent setup`: pick the chat app, enter the bot's details, install and turn on.
pub async fn wizard() -> anyhow::Result<()> {
    println!("remoteagent setup\n\nWhich chat app will you use on your phone?\n  1) Telegram (easiest: a bot made with @BotFather)\n  2) Matrix / Element X (end-to-end encrypted, needs two matrix.org accounts)");
    let pick = ask("1 or 2", Some("1"));
    if pick.starts_with('2') || pick.eq_ignore_ascii_case("matrix") {
        println!("\nMatrix: your own account plus a second account for the bot, both on matrix.org (or your server).");
        let hs = ask("Homeserver URL", Some(&paths::setting("MATRIX_HOMESERVER_URL").unwrap_or_else(|| "https://matrix.org".into())));
        let user = ask("Bot user (e.g. mybot, or @mybot:matrix.org)", paths::setting("MATRIX_BOT_USER").as_deref());
        let pass = ask("Bot password", None);
        let owner = loop {
            let o = ask("Your own account (@you:matrix.org)", paths::setting("MATRIX_OWNER").as_deref());
            if o.starts_with('@') && o.contains(':') {
                break o;
            }
            println!("It must look like @you:matrix.org");
        };
        save_config(&[("REMOTEAGENT_TRANSPORT", "matrix".into()), ("MATRIX_HOMESERVER_URL", hs), ("MATRIX_BOT_USER", user), ("MATRIX_BOT_PASSWORD", pass), ("MATRIX_OWNER", owner)])?;
        println!("\nThe bot invites you to its rooms when the first session starts: accept them in Element X.");
    } else {
        println!("\nTelegram: in Telegram, talk to @BotFather, send /newbot, pick a name, and paste the token it gives you.");
        let token = ask("Bot token (looks like 123456789:ABC...)", None);
        let (bot, owner, name) = crate::telegram::discover_owner(&token).await.context("Telegram setup failed: copy the token again from @BotFather (/mybots > your bot > API Token)")?;
        println!("\nMessage received from: {name} (id {owner})");
        if !ask("Is that you? (y/n)", Some("y")).to_lowercase().starts_with('y') {
            bail!("setup stopped: run `remoteagent setup` again and send the first message yourself");
        }
        save_config(&[("REMOTEAGENT_TRANSPORT", "telegram".into()), ("TELEGRAM_BOT_TOKEN", token.clone()), ("TELEGRAM_OWNER_ID", owner.to_string())])?;
        if let Err(e) = crate::telegram::hello(&token, owner).await {
            println!("[warn] could not greet you on Telegram: {e}");
        }
        println!("Only you ({name}) can use @{bot}: messages from anyone else are ignored.");
    }
    println!();
    voice_setup().await;
    on().await?;
    println!("\nNext: open a new PowerShell window and run `claude` in any project; that session gets its own chat. `remoteagent doctor` checks the rest (voice messages need ffmpeg and a Whisper model).");
    Ok(())
}

/// Voice notes need ffmpeg and the Whisper model: offer to install both.
async fn voice_setup() {
    if paths::which("ffmpeg").is_none() && ask("Voice messages need ffmpeg. Install it now with winget? (y/n)", Some("y")).to_lowercase().starts_with('y') {
        let ok = Command::new("winget")
            .args(["install", "-e", "--id", "Gyan.FFmpeg", "--accept-source-agreements", "--accept-package-agreements"])
            .status()
            .is_ok_and(|s| s.success());
        println!("{}", if ok { "[ok] ffmpeg installed (open a new terminal to use it)" } else { "[warn] could not install ffmpeg: run `winget install Gyan.FFmpeg` yourself" });
    }
    let model = crate::stt::model_path();
    if !model.is_file() && ask("Voice messages need the Whisper model (about 830 MB). Download it now? (y/n)", Some("y")).to_lowercase().starts_with('y') {
        match download(crate::stt::MODEL_URL, &model).await {
            Ok(()) => println!("[ok] voice model saved in {}", model.display()),
            Err(e) => println!("[warn] could not download the voice model ({e:#}): run `remoteagent setup` again later"),
        }
    }
}

/// Download to `dest` through a .part file, printing progress.
async fn download(url: &str, dest: &Path) -> anyhow::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dest.parent().context("bad path")?)?;
    let part = dest.with_extension("part");
    let mut r = reqwest::Client::new().get(url).send().await?.error_for_status()?;
    let total = r.content_length().unwrap_or(0);
    let mut f = std::fs::File::create(&part)?;
    let (mut got, mut shown) = (0u64, 0u64);
    while let Some(chunk) = r.chunk().await? {
        f.write_all(&chunk)?;
        got += chunk.len() as u64;
        if total > 0 && got * 20 / total > shown {
            shown = got * 20 / total;
            print!("\r  {}% ", got * 100 / total);
            let _ = std::io::stdout().flush();
        }
    }
    println!();
    drop(f);
    if total > 0 && got != total {
        bail!("download cut short ({got} of {total} bytes)");
    }
    std::fs::rename(&part, dest)?;
    Ok(())
}

/// `remoteagent doctor`: what is set up and what is missing, with the fix for each.
pub async fn doctor() -> anyhow::Result<()> {
    let ok = |good: bool, what: &str, fix: &str| {
        if good {
            println!("[ok]   {what}");
        } else {
            println!("[fix]  {what}: {fix}");
        }
    };
    let opt = |good: bool, what: &str, without: &str| {
        if good {
            println!("[ok]   {what}");
        } else {
            println!("[--]   {what} not found: {without}");
        }
    };
    ok(paths::which("claude").is_some(), "Claude Code (claude on PATH)", "install Claude Code first");
    let transport = crate::chat::transport();
    println!("       chat app: {transport}");
    for k in crate::chat::required_settings(&transport) {
        ok(paths::setting(k).is_some(), k, "run `remoteagent setup`");
    }
    ok(paths::bin().is_file(), "installed in ~/.remoteagent/bin", "run `remoteagent setup` (or `remoteagent install`)");
    ok(!paths::is_off(), "turned on", "run `remoteagent on`");
    ok(profiles_can_run(), "PowerShell runs your profile (adds the channel to `claude`)", "run `Set-ExecutionPolicy -Scope CurrentUser RemoteSigned` in PowerShell");
    ok(paths::which("ffmpeg").is_some(), "ffmpeg (voice messages)", "winget install Gyan.FFmpeg");
    ok(crate::stt::model_path().is_file(), "Whisper model (voice messages)", "run `remoteagent setup` (it downloads the model)");
    opt(crate::launch::has_warp(), "Warp", "sessions opened from the phone use a console window");
    opt(crate::launch::has_claudeconnect(), "claudeconnect", "sessions get only the remoteagent channel");
    opt(paths::which("rclone").is_some(), "rclone (files over 8 MB go to Google Drive)", "bigger files cannot be shared");
    match tokio::time::timeout(std::time::Duration::from_secs(3), crate::ipc::oneshot(&crate::ipc::Msg::Status, true)).await {
        Ok(Ok(Some(crate::ipc::Msg::Info { text }))) => println!("[ok]   daemon: {text}"),
        _ => println!("[--]   daemon not running (it starts with the first session; log: {})", paths::log().display()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_edit_is_idempotent_and_removable() {
        let base = "Set-Alias ll ls\n";
        let once = edit_profile(base, Some("# >>> remoteagent >>>\nX\n# <<< remoteagent <<<"));
        let twice = edit_profile(&once, Some("# >>> remoteagent >>>\nX\n# <<< remoteagent <<<"));
        assert_eq!(once, twice);
        assert!(once.starts_with("Set-Alias ll ls"));
        assert_eq!(edit_profile(&once, None), base);
        assert!(profile_block().contains("--dangerously-load-development-channels @chan"));
    }

    #[test]
    fn config_merge_replaces_keys() {
        let t = merge_config("", &[("A", "1".into())]);
        assert!(t.starts_with("# remoteagent"));
        let t2 = merge_config(&t, &[("A", "2".into()), ("B", "x".into())]);
        assert_eq!(crate::paths::parse_config(&t2), vec![("A".into(), "2".into()), ("B".into(), "x".into())]);
    }
}
