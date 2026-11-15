//! Opening Claude Code sessions from the phone.
//!
//! `open_tab` writes a Warp tab config and opens it (warp://tab_config/<name>); the tab runs
//! `claudechat start ...`. `start` runs `claude` with the channel flags in the same console, asks
//! the phone (through the daemon) to accept Claude Code's startup questions, and on "si" types
//! Enter into the console.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, bail};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::ipc::{self, Msg};
use crate::paths;

/// What `claude` gets besides the user's args, same as the `claude` profile function.
fn channel_args() -> Vec<String> {
    let home = paths::home();
    vec![
        "--mcp-config".into(),
        home.join("mcp.json").to_string_lossy().into(),
        "--settings".into(),
        home.join("settings.json").to_string_lossy().into(),
        "--dangerously-load-development-channels".into(),
        "server:claudechat".into(),
        "server:claudeconnect".into(),
    ]
}

/// Args for `claudechat start`: "new", "continue" or "resume" (with a session id).
pub fn mode_args(mode: &str, session_id: Option<&str>) -> anyhow::Result<Vec<String>> {
    Ok(match mode {
        "" | "new" => vec![],
        "continue" => vec!["-c".into()],
        "resume" => {
            let id = session_id.unwrap_or_default();
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                bail!("resume needs a session id (letters, digits and dashes)");
            }
            vec!["-r".into(), id.into()]
        }
        m => bail!("unknown mode {m}: use new, continue or resume"),
    })
}

fn tab_configs() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(r"warp\Warp\data\tab_configs")
}

/// TOML for a Warp tab that runs `claudechat start <args>` in `dir` and closes when it ends.
/// Literal strings ('...') so Windows backslashes are not escapes.
pub fn tab_toml(name: &str, dir: &Path, exe: &Path, args: &[String]) -> anyhow::Result<String> {
    let (d, e) = (dir.to_string_lossy(), exe.to_string_lossy());
    if d.contains('\'') || e.contains('\'') || d.contains('"') {
        bail!("paths with quotes are not supported: {d}");
    }
    let args: String = args.iter().map(|a| format!(" {a}")).collect();
    Ok(format!(
        "name = '{name}'\n[[panes]]\nid = 'main'\ntype = 'terminal'\ndirectory = '{d}'\ncommands = ['& \"{e}\" start{args}; exit']\n"
    ))
}

/// Open a new Warp tab running a Claude Code session in `dir`.
pub fn open_tab(dir: &Path, args: &[String]) -> anyhow::Result<()> {
    if !dir.is_dir() {
        bail!("{} is not a folder", dir.display());
    }
    let folder = tab_configs();
    std::fs::create_dir_all(&folder)?;
    // Old configs from earlier launches: Warp has read them already.
    for e in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with("claudechat-") {
            let _ = std::fs::remove_file(e.path());
        }
    }
    // A fresh name each time: Warp caches a config it has already loaded.
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let name = format!("claudechat-{stamp}");
    let exe = if paths::bin().is_file() { paths::bin() } else { std::env::current_exe()? };
    std::fs::write(folder.join(format!("{name}.toml")), tab_toml(&name, dir, &exe, args)?)?;
    Command::new("cmd").args(["/C", "start", "", &format!("warp://tab_config/{name}")]).spawn().context("opening Warp")?;
    Ok(())
}

/// One key press: (virtual key, scan code, character).
type Key = (u16, u16, u16);

const ENTER: Key = (0x0D, 0x1C, 13);

fn text_keys(text: &str) -> Vec<Key> {
    text.encode_utf16().map(|c| if c == 13 { ENTER } else { (0, 0, c) }).collect()
}

/// A named key, in English or Spanish ("down", "abajo", "enter", "esc"...).
fn named_key(name: &str) -> Option<Key> {
    Some(match name {
        "up" | "arriba" | "subir" => (0x26, 0x48, 0),
        "down" | "abajo" | "bajar" => (0x28, 0x50, 0),
        "left" | "izquierda" => (0x25, 0x4B, 0),
        "right" | "derecha" => (0x27, 0x4D, 0),
        "enter" | "intro" | "ok" => ENTER,
        "esc" | "escape" | "salir" | "cancelar" => (0x1B, 0x01, 0x1B),
        "tab" => (0x09, 0x0F, 9),
        "space" | "espacio" => (0x20, 0x39, 0x20),
        "backspace" | "borrar" => (0x08, 0x0E, 8),
        _ => return None,
    })
}

/// "abajo abajo enter", "2", "esc": the keys to press one by one, or None if `spec` is not only
/// key names and numbers (then it is an ordinary message).
pub fn parse_keys(spec: &str) -> Option<Vec<Vec<Key>>> {
    let words: Vec<String> = spec.split([' ', ',']).filter(|w| !w.is_empty()).map(|w| w.to_lowercase()).collect();
    if words.is_empty() {
        return None;
    }
    words.iter().map(|w| if w.chars().all(|c| c.is_ascii_digit()) { Some(text_keys(w)) } else { named_key(w).map(|k| vec![k]) }).collect()
}

/// Key presses (down + up) written to a console input handle.
unsafe fn write_keys(input: windows_sys::Win32::Foundation::HANDLE, keys: &[Key]) -> bool {
    use windows_sys::Win32::System::Console::{INPUT_RECORD, KEY_EVENT, WriteConsoleInputW};
    let mut recs: Vec<INPUT_RECORD> = vec![];
    for &(vk, scan, c) in keys {
        for down in [1, 0] {
            let mut r: INPUT_RECORD = unsafe { std::mem::zeroed() };
            r.EventType = KEY_EVENT as u16;
            let k = unsafe { &mut r.Event.KeyEvent };
            k.bKeyDown = down;
            k.wRepeatCount = 1;
            k.wVirtualKeyCode = vk;
            k.wVirtualScanCode = scan;
            k.uChar.UnicodeChar = c;
            recs.push(r);
        }
    }
    let mut written = 0;
    unsafe { WriteConsoleInputW(input, recs.as_ptr(), recs.len() as u32, &mut written) != 0 }
}

/// Type Enter into this process's console (which `claude`, our child, is reading).
fn press_enter() {
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE};
    unsafe {
        write_keys(GetStdHandle(STD_INPUT_HANDLE), &[ENTER]);
    }
}

/// Attach to the console of process `pid` and run `f` with its "CONIN$" or "CONOUT$". Only in a
/// separate process without a console: a process can attach to only one console at a time.
fn on_console<T>(pid: u32, dev: &str, f: impl FnOnce(windows_sys::Win32::Foundation::HANDLE) -> anyhow::Result<T>) -> anyhow::Result<T> {
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::Console::{AttachConsole, FreeConsole};
    unsafe {
        FreeConsole();
        if AttachConsole(pid) == 0 {
            bail!("cannot attach to the console of process {pid}: {}", std::io::Error::last_os_error());
        }
        let name: Vec<u16> = format!("{dev}\0").encode_utf16().collect();
        let h = CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
        if h == INVALID_HANDLE_VALUE {
            FreeConsole();
            bail!("cannot open {dev}: {}", std::io::Error::last_os_error());
        }
        let r = f(h);
        CloseHandle(h);
        FreeConsole();
        r
    }
}

/// `claudechat type <pid> <text>`: type `text` and Enter into the console of process `pid` (a
/// Claude Code session), as if someone typed it at the PC.
pub fn type_into(pid: u32, text: &str) -> anyhow::Result<()> {
    let text: String = text.replace(['\r', '\n'], " ");
    on_console(pid, "CONIN$", |h| unsafe {
        let ok = write_keys(h, &text_keys(&text));
        // Enter separately, a moment later: Claude Code treats a burst with Enter as a paste.
        std::thread::sleep(Duration::from_millis(300));
        anyhow::ensure!(ok && write_keys(h, &[ENTER]), "writing to the console failed");
        Ok(())
    })
}

/// `claudechat keys <pid> <spec>`: press keys (see parse_keys) in the console of process `pid`,
/// one at a time so a menu redraws between them.
pub fn keys_into(pid: u32, spec: &str) -> anyhow::Result<()> {
    let keys = parse_keys(spec).ok_or_else(|| anyhow::anyhow!("unknown keys: {spec} (use up, down, left, right, enter, esc, tab, space, backspace or numbers)"))?;
    on_console(pid, "CONIN$", |h| {
        for k in keys {
            anyhow::ensure!(unsafe { write_keys(h, &k) }, "writing to the console failed");
            std::thread::sleep(Duration::from_millis(120));
        }
        Ok(())
    })
}

/// `claudechat screen <pid>`: the visible text of the console of process `pid`.
pub fn read_screen(pid: u32) -> anyhow::Result<String> {
    use windows_sys::Win32::System::Console::{CONSOLE_SCREEN_BUFFER_INFO, COORD, GetConsoleScreenBufferInfo, ReadConsoleOutputCharacterW};
    on_console(pid, "CONOUT$", |h| unsafe {
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        anyhow::ensure!(GetConsoleScreenBufferInfo(h, &mut info) != 0, "cannot read the console: {}", std::io::Error::last_os_error());
        let width = info.dwSize.X.max(1) as usize;
        let mut buf = vec![0u16; width];
        let mut out = String::new();
        for y in info.srWindow.Top..=info.srWindow.Bottom {
            let mut read = 0;
            ReadConsoleOutputCharacterW(h, buf.as_mut_ptr(), width as u32, COORD { X: 0, Y: y }, &mut read);
            out.push_str(String::from_utf16_lossy(&buf[..read as usize]).trim_end());
            out.push('\n');
        }
        Ok(out)
    })
}

/// Run `claudechat <args>` detached (no console of its own, so it can attach to a session's)
/// and return what it printed.
fn detached(args: &[&str]) -> anyhow::Result<String> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    let exe = if paths::bin().is_file() { paths::bin() } else { std::env::current_exe()? };
    let out = Command::new(exe).args(args).creation_flags(DETACHED_PROCESS).output()?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn spawn_type(pid: u32, text: &str) -> anyhow::Result<()> {
    detached(&["type", &pid.to_string(), text]).map(drop)
}

pub fn spawn_screen(pid: u32) -> anyhow::Result<String> {
    detached(&["screen", &pid.to_string()])
}

/// A Claude Code menu (a "❯"/">" pointer above an "Esc to ..." / "Enter to ..." hint) at the
/// bottom of `screen`: its lines, from the rule above it down to the hint. Not a menu when the
/// input box (a ">" line between rules) is below the hint.
pub fn menu(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().filter(|l| !l.trim().is_empty()).collect();
    let bottom = &lines[lines.len().saturating_sub(30)..];
    let hint = bottom.iter().rposition(|l| ["Esc to", "Enter to", "to select", "to confirm", "to cancel"].iter().any(|h| l.contains(h)))?;
    let is_rule = |l: &str| l.trim_start().starts_with(['─', '▔', '╭', '┌']);
    if bottom[hint..].iter().any(|l| is_rule(l)) {
        return None; // the hint is old output; the input box is open below it
    }
    let pointer = bottom[..hint].iter().rposition(|l| {
        let t = l.trim_start_matches(['│', ' ']);
        t.starts_with("❯ ") || t.starts_with("> ")
    })?;
    let start = bottom[..pointer].iter().rposition(|l| is_rule(l)).map_or(pointer.saturating_sub(10), |r| r + 1);
    let text: Vec<&str> = bottom[start..=hint].iter().map(|l| l.trim_matches(['│', '╭', '╰', '─', '╮', '╯', ' '])).filter(|l| !l.is_empty()).collect();
    Some(text.join("\n"))
}

/// The last `n` non-empty lines of `screen`.
pub fn tail(screen: &str, n: usize) -> String {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

pub const MENU_HELP: &str = "Responde con el número, o arriba / abajo / enter / esc (varias seguidas valen: abajo abajo enter).";

/// After a command was typed into session `pid`: watch its screen for up to a minute and return
/// the menu if one opens (it opens once the session's current turn ends).
pub async fn watch_menu(pid: u32) -> Option<String> {
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let s = tokio::task::spawn_blocking(move || spawn_screen(pid)).await.ok()?.ok()?;
        if let Some(m) = menu(&s) {
            return Some(format!("Menú abierto:\n{m}\n\n{MENU_HELP}"));
        }
    }
    None
}

/// Press `spec` in session `pid` and say what the screen shows next: the menu still open, or the
/// end of the screen once it closed.
pub async fn press(pid: u32, spec: String) -> anyhow::Result<String> {
    tokio::task::spawn_blocking(move || detached(&["keys", &pid.to_string(), &spec])).await??;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let s = tokio::task::spawn_blocking(move || spawn_screen(pid)).await??;
    Ok(match menu(&s) {
        Some(m) => format!("{m}\n\n{MENU_HELP}"),
        None => format!("Menú cerrado. Pantalla:\n{}", tail(&s, 12)),
    })
}

/// Connect to the daemon, starting it if needed.
async fn daemon_link() -> Option<tokio::net::windows::named_pipe::NamedPipeClient> {
    for i in 0..20 {
        if let Ok(p) = ipc::connect() {
            return Some(p);
        }
        if i == 0 {
            let _ = crate::setup::spawn_daemon();
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    None
}

/// After Enter, how long the session gets to connect before we assume a second startup question
/// (trust this folder came first, development channels is next) and press Enter again.
const SECOND_ENTER_AFTER: Duration = Duration::from_secs(4);

/// `claudechat start [claude args]`: run claude with the channels. Claude Code asks one or two
/// startup questions (trust this folder, only for a new folder; development channels, always).
/// The console is not readable under Warp, so the phone gets one question for both; "si" presses
/// Enter (the default option is "yes" in both), and again if the session has not connected
/// SECOND_ENTER_AFTER later. "no" ends the session.
pub async fn start(args: Vec<String>) -> anyhow::Result<()> {
    let dir = std::env::current_dir()?;
    let mut cmd = tokio::process::Command::new("claude");
    // Opened from the phone: away mode, nothing worth writing in the terminal.
    cmd.arg("--dangerously-skip-permissions").args(&args).args(channel_args()).env("CLAUDECONNECT_CHANNEL", "1").env("CLAUDECHAT_REMOTE", "1");
    let mut child = cmd.spawn().context("starting claude (is it on PATH?)")?;
    let name = crate::mcp::session_name(&dir);

    // Messages from the daemon: Verdict (the answer) or Info (the session connected).
    let (msg_tx, mut msg_rx) = tokio::sync::mpsc::unbounded_channel::<Msg>();
    if let Some(pipe) = daemon_link().await {
        let (r, mut w) = tokio::io::split(pipe);
        let ask = Msg::Launch { name, dir: dir.to_string_lossy().into(), prompt: "startup".into() };
        if w.write_all(ipc::encode(&ask).as_bytes()).await.is_ok() {
            tokio::spawn(async move {
                let _keep_open = w;
                let mut lines = BufReader::new(r).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(m) = ipc::decode(&line) {
                        let _ = msg_tx.send(m);
                    }
                }
            });
        }
    }

    let mut second_enter: Option<tokio::time::Instant> = None;
    loop {
        let wait_second = async {
            match second_enter {
                Some(t) => tokio::time::sleep_until(t).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            status = child.wait() => std::process::exit(status?.code().unwrap_or(0)),
            m = msg_rx.recv() => match m {
                Some(Msg::Verdict { allow: true, .. }) => {
                    press_enter();
                    second_enter = Some(tokio::time::Instant::now() + SECOND_ENTER_AFTER);
                }
                Some(Msg::Verdict { allow: false, .. }) => {
                    let _ = child.kill().await;
                    break;
                }
                Some(Msg::Info { .. }) | None => break, // connected, or no daemon
                _ => {}
            },
            _ = wait_second => {
                press_enter();
                second_enter = None;
            }
        }
    }
    let status = child.wait().await?;
    std::process::exit(status.code().unwrap_or(0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes() {
        assert!(mode_args("new", None).unwrap().is_empty());
        assert_eq!(mode_args("continue", None).unwrap(), ["-c"]);
        assert_eq!(mode_args("resume", Some("ab-12")).unwrap(), ["-r", "ab-12"]);
        assert!(mode_args("resume", Some("x; rm")).is_err());
        assert!(mode_args("resume", None).is_err());
        assert!(mode_args("otro", None).is_err());
    }

    const MODEL_MENU: &str = "● earlier output\n▔▔▔▔▔▔▔▔▔▔\n   Select model\n\n     1.  Default (recommended)  Opus\n   > 2.  Haiku 5.5 √            Fastest\n\n   Enter to set as default · s to use this session only · Esc to cancel\n";

    #[test]
    fn menus() {
        let m = menu(MODEL_MENU).unwrap();
        assert!(m.starts_with("Select model\n1.  Default"), "{m}");
        assert!(m.ends_with("Esc to cancel"));
        // Input box open below an old hint: no menu.
        let closed = format!("{MODEL_MENU}────\n> \n────\n  status line\n");
        assert!(menu(&closed).is_none());
        assert!(menu("hello\n> \n").is_none());
    }

    #[test]
    fn key_specs() {
        assert_eq!(parse_keys("abajo, Abajo enter").unwrap().len(), 3);
        assert_eq!(parse_keys("2").unwrap(), vec![vec![(0, 0, '2' as u16)]]);
        assert!(parse_keys("abajo por favor").is_none());
        assert!(parse_keys("  ").is_none());
    }

    #[test]
    fn toml_uses_literal_strings() {
        let t = tab_toml("claudechat-1", Path::new(r"C:\Users\x\Mi Proyecto"), Path::new(r"C:\b\claudechat.exe"), &["-c".into()]).unwrap();
        assert!(t.contains(r"directory = 'C:\Users\x\Mi Proyecto'"));
        assert!(t.contains(r#"commands = ['& "C:\b\claudechat.exe" start -c; exit']"#));
        assert!(tab_toml("n", Path::new(r"C:\it's"), Path::new("x"), &[]).is_err());
    }
}
