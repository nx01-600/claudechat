//! Opening Claude Code sessions from the phone.
//!
//! `open_tab` writes a Warp tab config and opens it (warp://tab_config/<name>); the tab runs
//! `remoteagent start ...`. `start` runs `claude` with the channel flags in the same console and
//! answers Claude Code's startup questions itself (trust this folder, development channels).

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
        "server:remoteagent".into(),
    ]
    .into_iter()
    .chain(has_claudeconnect().then(|| "server:claudeconnect".into()))
    .collect()
}

/// claudeconnect (messages between sessions on different PCs) is optional.
pub fn has_claudeconnect() -> bool {
    paths::which("claudeconnect").is_some()
}

/// Warp is optional: without it sessions open in a console window. Sessions open through its
/// warp:// links, so the registered link handler is what counts.
pub fn has_warp() -> bool {
    Command::new("reg").args(["query", r"HKCR\warp"]).output().is_ok_and(|o| o.status.success())
}

/// Args for `remoteagent start`: "new", "continue" or "resume" (with a session id).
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

/// TOML for a Warp tab that runs `remoteagent start <args>` in `dir` and closes when it ends.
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
        if e.file_name().to_string_lossy().starts_with("remoteagent-") {
            let _ = std::fs::remove_file(e.path());
        }
    }
    // A fresh name each time: Warp caches a config it has already loaded.
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let name = format!("remoteagent-{stamp}");
    let exe = if paths::bin().is_file() { paths::bin() } else { std::env::current_exe()? };
    std::fs::write(folder.join(format!("{name}.toml")), tab_toml(&name, dir, &exe, args)?)?;
    shell_open(&format!("warp://tab_config/{name}"))
}

/// Open through Explorer, as a double click would: if this starts Warp, Warp (and every tab in
/// it) gets the user's own environment, not the hub's (hub flags, wallenv secrets).
fn shell_open(target: &str) -> anyhow::Result<()> {
    // explorer.exe exits with 1 even when it worked: only a failed spawn is an error.
    Command::new("explorer.exe").arg(target).spawn().context("opening through Explorer")?;
    Ok(())
}

/// Emergency route when Warp does not respond: a plain console window running the session.
pub fn open_console(dir: &Path, args: &[String]) -> anyhow::Result<()> {
    if !dir.is_dir() {
        bail!("{} is not a folder", dir.display());
    }
    let exe = if paths::bin().is_file() { paths::bin() } else { std::env::current_exe()? };
    let (d, e) = (dir.to_string_lossy(), exe.to_string_lossy());
    if d.contains('"') || d.contains('%') || e.contains('"') {
        bail!("paths with quotes or % are not supported: {d}");
    }
    let args: String = args.iter().map(|a| format!(" {a}")).collect();
    let script = paths::home().join("open-session.cmd");
    std::fs::write(&script, format!("@echo off\r\nchcp 65001 >nul\r\ncd /d \"{d}\"\r\n\"{e}\" start{args}\r\n"))?;
    shell_open(&script.to_string_lossy())
}

/// One key press: (virtual key, scan code, character).
type Key = (u16, u16, u16);

const ENTER: Key = (0x0D, 0x1C, 13);

fn text_keys(text: &str) -> Vec<Key> {
    text.encode_utf16().map(|c| if c == 13 { ENTER } else { (0, 0, c) }).collect()
}

/// A named key, in English or Spanish, or its short form ("ab" abajo, "ar" arriba, "iz", "de").
fn named_key(name: &str) -> Option<Key> {
    Some(match name {
        "up" | "arriba" | "subir" | "ar" => (0x26, 0x48, 0),
        "down" | "abajo" | "bajar" | "ab" => (0x28, 0x50, 0),
        // "is": how dictation tends to write "iz"
        "left" | "izquierda" | "iz" | "izq" | "is" => (0x25, 0x4B, 0),
        "right" | "derecha" | "de" | "der" => (0x27, 0x4D, 0),
        "enter" | "intro" | "ok" => ENTER,
        "esc" | "escape" | "salir" | "cancelar" => ESC,
        "tab" => (0x09, 0x0F, 9),
        "space" | "espacio" => (0x20, 0x39, 0x20),
        "backspace" | "borrar" => (0x08, 0x0E, 8),
        _ => return None,
    })
}

const ESC: Key = (0x1B, 0x01, 0x1B);

/// The words of a phone message, lowercased, without punctuation ("Abajo, abajo. Enter." from a
/// voice note is "abajo abajo enter").
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// "2", "dos", "two".
fn number(w: &str) -> Option<usize> {
    if w.chars().all(|c| c.is_ascii_digit()) {
        return w.parse().ok();
    }
    const WORDS: [&[&str]; 10] = [
        &["uno", "una", "one"],
        &["dos", "two"],
        &["tres", "three"],
        &["cuatro", "four"],
        &["cinco", "five"],
        &["seis", "six"],
        &["siete", "seven"],
        &["ocho", "eight"],
        &["nueve", "nine"],
        &["diez", "ten"],
    ];
    WORDS.iter().position(|ws| ws.contains(&w)).map(|i| i + 1)
}

/// "abajo abajo enter", "2", "esc": the keys to press one by one, or None if `spec` is not only
/// key names and numbers (then it is an ordinary message).
pub fn parse_keys(spec: &str) -> Option<Vec<Vec<Key>>> {
    let words = words(spec);
    if words.is_empty() {
        return None;
    }
    words.iter().map(|w| if w.chars().all(|c| c.is_ascii_digit()) { Some(text_keys(w)) } else { named_key(w).map(|k| vec![k]) }).collect()
}

/// What the owner answered to a menu.
#[derive(Debug, PartialEq)]
pub enum Input {
    /// "2", "dos", "la 2", "opción dos": go to that option and press Enter.
    Pick(usize),
    /// "ab ab enter", "esc": these keys, normalized.
    Keys(String),
}

/// A phone message that only drives a menu, or None (then it is an ordinary message).
pub fn parse_input(text: &str) -> Option<Input> {
    let ws: Vec<String> = words(text).into_iter().filter(|w| !["la", "el", "opcion", "opción", "numero", "número", "option"].contains(&w.as_str())).collect();
    // "2", or "dos, enter" (picking already ends with Enter).
    if let Some((w, rest)) = ws.split_first() {
        if let Some(n) = number(w).filter(|_| rest.iter().all(|r| named_key(r) == Some(ENTER))) {
            return Some(Input::Pick(n));
        }
    }
    let spec = ws.join(" ");
    parse_keys(&spec).map(|_| Input::Keys(spec))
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

/// `remoteagent type <pid> <text>`: type `text` and Enter into the console of process `pid` (a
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

/// `remoteagent keys <pid> <spec>`: press keys (see parse_keys) in the console of process `pid`,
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

/// `remoteagent screen <pid>`: the visible text of the console of process `pid`.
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

/// Run `remoteagent <args>` detached (no console of its own, so it can attach to a session's)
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

//// A Claude Code menu read from the screen.
#[derive(Debug)]
pub struct Menu {
    /// What the phone sees: the menu with its options numbered and the cursor marked.
    pub text: String,
    /// The number shown for each visible option, top to bottom (None: reachable only with
    /// arrows), and the option the cursor is on (0-based).
    pub numbers: Vec<Option<usize>>,
    pub cursor: usize,
}

fn is_rule(l: &str) -> bool {
    l.trim_start().starts_with(['─', '▔', '╭', '┌', '╰', '└'])
}

/// The column where a line's text starts (after spaces and box borders) and the text.
fn indent(l: &str) -> (usize, &str) {
    let rest = l.trim_start_matches(['│', ' ']);
    (l.chars().count() - rest.chars().count(), rest.trim_end_matches(['│', ' ']))
}

/// A line with a mark in front: the pointer ("❯ 2. Haiku", "> Auto-compact") or a scroll arrow
/// on the first/last visible option ("↑ 3.  Fable"). The column of its text, the text, and
/// whether it is the pointer.
fn marked(l: &str) -> Option<(usize, &str, bool)> {
    let (col, rest) = indent(l);
    let (after, pointer) = [('❯', true), ('>', true), ('↑', false), ('↓', false)].iter().find_map(|&(m, p)| rest.strip_prefix(m).map(|a| (a, p)))?;
    let text = after.trim_start();
    (text.len() < after.len()).then(|| (col + 1 + after.len() - text.len(), text, pointer))
}

fn pointed(l: &str) -> Option<(usize, &str)> {
    marked(l).filter(|m| m.2).map(|(c, t, _)| (c, t))
}

/// "2.  Haiku" -> (2, "Haiku").
fn own_number(t: &str) -> Option<(usize, &str)> {
    let (n, rest) = t.split_once('.')?;
    if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) || !rest.starts_with(' ') {
        return None;
    }
    Some((n.parse().ok()?, rest.trim_start()))
}

/// Runs of 3+ spaces (column padding) down to 2, so lines fit a phone.
fn squeeze(t: &str) -> String {
    let mut out = String::new();
    let mut spaces = 0;
    for c in t.chars() {
        if c == ' ' {
            spaces += 1;
            if spaces <= 2 {
                out.push(' ');
            }
        } else {
            spaces = 0;
            out.push(c);
        }
    }
    out
}

/// A Claude Code menu (a "❯"/">" pointer above an "Esc to ..." / "Enter to ..." hint) at the
/// bottom of `screen`. Not a menu when the input box (a ">" line between rules) is below the hint.
/// Options are the lines whose text starts in the pointer line's text column; deeper lines are
/// descriptions, shallower ones titles and hints. Numbers: the menu's own when it has them
/// (unnumbered options in it, like "More models", get none), else 1, 2, 3... top to bottom.
pub fn menu(screen: &str) -> Option<Menu> {
    let lines: Vec<&str> = screen.lines().filter(|l| !l.trim().is_empty()).collect();
    let bottom = &lines[lines.len().saturating_sub(30)..];
    let hint = bottom.iter().rposition(|l| ["Esc to", "Enter to", "to select", "to confirm", "to cancel", "to close", "to navigate"].iter().any(|h| l.contains(h)))?;
    if bottom[hint..].iter().any(|l| is_rule(l)) {
        return None; // the hint is old output; the input box is open below it
    }
    let pointer = bottom[..hint].iter().rposition(|l| pointed(l).is_some())?;
    let start = bottom[..pointer].iter().rposition(|l| is_rule(l)).map_or(pointer.saturating_sub(10), |r| r + 1);
    let (col, _) = pointed(bottom[pointer])?;

    // Each line: Ok((the menu's own number, label)) for an option, Err(text) otherwise.
    let mut rows: Vec<Result<(Option<usize>, String), String>> = vec![];
    let mut cursor = 0;
    for (i, l) in bottom.iter().enumerate().take(hint + 1).skip(start) {
        let option = match marked(l) {
            // A scroll arrow marks an option only on a numbered one ("↑ 3.  Fable"), not "↓ 32 more".
            Some((c, t, p)) if c == col && (p || own_number(t).is_some()) => Some(t),
            Some(_) => None,
            None => Some(indent(l)).filter(|(c, t)| *c == col && !t.starts_with(['↓', '↑'])).map(|(_, t)| t),
        };
        match option {
            Some(t) => {
                if i == pointer {
                    cursor = rows.iter().filter(|r| r.is_ok()).count();
                }
                let (n, label) = own_number(t).map_or((None, t), |(n, r)| (Some(n), r));
                rows.push(Ok((n, squeeze(label))));
            }
            None => {
                let t = l.trim_matches(['│', '╭', '╰', '─', '╮', '╯', ' ']);
                if !t.is_empty() {
                    rows.push(Err(squeeze(t)));
                }
            }
        }
    }
    let own = rows.iter().any(|r| matches!(r, Ok((Some(_), _))));
    let mut numbers = vec![];
    let text: Vec<String> = rows
        .into_iter()
        .map(|r| match r {
            Err(t) => t,
            Ok((n, label)) => {
                let n = if own { n } else { Some(numbers.len() + 1) };
                let mark = if numbers.len() == cursor { "→" } else { "   " };
                numbers.push(n);
                match n {
                    Some(n) => format!("{mark} {n}. {label}"),
                    None => format!("{mark} · {label}"),
                }
            }
        })
        .collect();
    Some(Menu { text: text.join("\n"), numbers, cursor })
}

/// Claude Code's spinner glyphs, in front of lines like "✽ Loading your Claude Code stats…".
const SPINNER: &[char] = &['·', '✢', '✳', '✶', '✻', '✽', '*'];

/// A read-only panel filling the screen (/usage, /status, /stats, /cost, /help): a "▔" border
/// with no input box below it and no cursor in it (a dialog with a cursor is a menu). Its text
/// for the phone, without the bar graphics, and whether part of it is still loading.
pub fn panel(screen: &str) -> Option<(String, bool)> {
    let lines: Vec<&str> = screen.lines().collect();
    let top = lines.iter().rposition(|l| l.trim_start().starts_with('▔'))?;
    let body = &lines[top + 1..];
    if body.iter().any(|l| l.trim_start().starts_with('─') || pointed(l).is_some()) {
        return None;
    }
    let (mut out, mut loading) = (vec![], false);
    for l in body {
        // Bars (█▌░▒▓) go and their "31% used" stays; heatmap rows, mostly "·", go whole.
        let t: String = l.chars().filter(|c| !('\u{2580}'..='\u{259F}').contains(c)).collect();
        let t = squeeze(t.trim().trim_end_matches(['↓', '↑']).trim_end());
        let dots = t.chars().filter(|&c| c == '·').count();
        if t.is_empty() || dots * 2 > t.chars().filter(|c| !c.is_whitespace()).count() {
            continue;
        }
        loading |= t.starts_with(SPINNER) && t.ends_with('…');
        out.push(t);
    }
    Some((out.join("\n"), loading))
}

/// The last `n` non-empty lines of `screen`.
pub fn tail(screen: &str, n: usize) -> String {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

pub const MENU_HELP: &str = "Responde con el número de la opción, o con teclas: ar / ab (arriba, abajo), iz / de, enter. Varias seguidas valen: ab ab enter. Para salir del menú: esc.";

/// What the phone gets for an open menu.
pub fn menu_text(m: &Menu) -> String {
    format!("Menú abierto (→ es donde está el cursor):\n{}\n\n{MENU_HELP}", m.text)
}

async fn screen_of(pid: u32) -> anyhow::Result<String> {
    tokio::task::spawn_blocking(move || spawn_screen(pid)).await?
}

async fn press_keys(pid: u32, spec: String) -> anyhow::Result<()> {
    tokio::task::spawn_blocking(move || detached(&["keys", &pid.to_string(), &spec])).await?.map(drop)
}

/// The menu open in session `pid`, reading twice before saying there is none (a menu that
/// replaces another takes a moment to draw). Also the screen, for when there is none.
pub async fn open_menu(pid: u32) -> anyhow::Result<(Option<Menu>, String)> {
    let s = screen_of(pid).await?;
    if let Some(m) = menu(&s) {
        return Ok((Some(m), s));
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    let s = screen_of(pid).await?;
    Ok((menu(&s), s))
}

/// After a command was typed into session `pid`: watch its screen for up to a minute and return
/// the menu if one opens (it opens once the session's current turn ends). A read-only panel
/// (/usage) is returned once loaded and unchanged for a second, then closed with Esc: while it is
/// open Claude answers nothing.
pub async fn watch_menu(pid: u32) -> Option<String> {
    let (mut last, mut seen) = (None, 0);
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let s = screen_of(pid).await.ok()?;
        if let Some(m) = menu(&s) {
            return Some(menu_text(&m));
        }
        let Some((text, loading)) = panel(&s) else {
            last = None;
            continue;
        };
        seen += 1;
        // Still loading after 20 s: send what is there rather than leave it open.
        if (!loading && last.as_ref() == Some(&text)) || seen >= 20 {
            press_keys(pid, "esc".into()).await.ok()?;
            return Some(format!("{text}\n\n(Cerré esta pantalla con Esc para que Claude siga respondiendo.)"));
        }
        last = Some(text);
    }
    None
}

/// What session `pid` shows after a key that may have closed the menu.
async fn after(pid: u32, skipped: &[String]) -> anyhow::Result<String> {
    tokio::time::sleep(Duration::from_millis(800)).await;
    let (m, s) = open_menu(pid).await?;
    Ok(match m {
        Some(m) => menu_text(&m),
        None if skipped.is_empty() => format!("Menú cerrado. Pantalla:\n{}", tail(&s, 12)),
        None => format!("Menú cerrado, así que no presioné: {}. Pantalla:\n{}", skipped.join(" "), tail(&s, 12)),
    })
}

/// Answer the menu open in session `pid`.
pub async fn act(pid: u32, input: Input) -> anyhow::Result<String> {
    match input {
        Input::Pick(n) => pick(pid, n).await,
        Input::Keys(spec) => press(pid, spec).await,
    }
}

/// Press `spec` in session `pid`. Keys that can close the menu (Enter, Esc, a digit) end a
/// batch: if the menu is gone after one, the rest are not pressed, so they never land in the
/// prompt.
pub async fn press(pid: u32, spec: String) -> anyhow::Result<String> {
    let ws = words(&spec);
    let mut batch: Vec<String> = vec![];
    for (i, w) in ws.iter().enumerate() {
        batch.push(w.clone());
        let closes = w.chars().all(|c| c.is_ascii_digit()) || matches!(named_key(w), Some(ENTER | ESC));
        if closes && i + 1 < ws.len() {
            press_keys(pid, batch.join(" ")).await?;
            batch.clear();
            tokio::time::sleep(Duration::from_millis(800)).await;
            if open_menu(pid).await?.0.is_none() {
                return after(pid, &ws[i + 1..]).await;
            }
        }
    }
    if !batch.is_empty() {
        press_keys(pid, batch.join(" ")).await?;
    }
    after(pid, &[]).await
}

/// Option `n` (as numbered in menu_text): arrows from the cursor to it, a re-read to check the
/// cursor got there (notes between options are not selectable, so it can land off by one and
/// gets corrected), then Enter.
pub async fn pick(pid: u32, n: usize) -> anyhow::Result<String> {
    for _ in 0..4 {
        let Some(m) = open_menu(pid).await?.0 else {
            return Ok("No hay un menú abierto.".into());
        };
        let Some(target) = m.numbers.iter().position(|x| *x == Some(n)) else {
            return Ok(format!("La opción {n} no está a la vista en el menú. Usa ab / ar para moverte por la lista.\n\n{}", menu_text(&m)));
        };
        if m.cursor == target {
            press_keys(pid, "enter".into()).await?;
            return after(pid, &[]).await;
        }
        let key = if target > m.cursor { "down" } else { "up" };
        press_keys(pid, vec![key; target.abs_diff(m.cursor)].join(" ")).await?;
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    let m = open_menu(pid).await?.0;
    Ok(format!("No logré poner el cursor en la opción {n}, así que no presioné Enter.\n\n{}", m.map(|m| menu_text(&m)).unwrap_or_default()))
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

/// Claude Code's startup questions on screen: the dialog's title and its "yes" option (the
/// selected one when it opens).
const CHANNELS_Q: (&str, &str) = ("Loading development channels", "I am using this for local development");
const TRUST_Q: (&str, &str) = ("Quick safety check", "Yes, I trust this folder");

fn shows(screen: &str, q: (&str, &str)) -> bool {
    screen.contains(q.0) && screen.contains(q.1)
}

/// For up to a minute and a half, press Enter on Claude Code's startup questions in the console
/// of `pid`: trust this folder (only if `trust`) and development channels, once each. Development
/// channels is always asked, and last, so it ends the watch.
pub async fn accept_startup(pid: u32, trust: bool) {
    let mut trusted = !trust;
    for _ in 0..130 {
        tokio::time::sleep(Duration::from_millis(700)).await;
        let Ok(s) = screen_of(pid).await else { continue };
        if shows(&s, CHANNELS_Q) {
            let _ = press_keys(pid, "enter".into()).await;
            return;
        }
        if !trusted && shows(&s, TRUST_Q) {
            let _ = press_keys(pid, "enter".into()).await;
            trusted = true;
        }
    }
}

/// How long a session opened from the phone gets to link up before Claude Chat hears about it.
const CONNECT_WITHIN: Duration = Duration::from_secs(120);

/// `remoteagent start [claude args]`: run claude with the channels and answer its startup
/// questions (the owner asked for this folder, so trusting it is theirs too). If the session has
/// not linked up after CONNECT_WITHIN, Claude Chat gets the end of its screen.
pub async fn start(args: Vec<String>) -> anyhow::Result<()> {
    let dir = std::env::current_dir()?;
    let mut cmd = tokio::process::Command::new("claude");
    // Opened from the phone: away mode, nothing worth writing in the terminal.
    cmd.arg("--dangerously-skip-permissions").args(&args).args(channel_args()).env("CLAUDECONNECT_CHANNEL", "1").env("REMOTEAGENT_REMOTE", "1");
    // A Warp the hub started carries the hub's Claude Code variables: not this session's.
    for v in ["REMOTEAGENT_HUB", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_PROJECT_DIR", "CLAUDECODE"] {
        cmd.env_remove(v);
    }
    let mut child = cmd.spawn().context("starting claude (is it on PATH?)")?;
    let name = crate::mcp::session_name(&dir);
    // Same console as claude: this process's screen and keys are its.
    tokio::spawn(accept_startup(std::process::id(), true));

    // The daemon answers Info when the session links up.
    let (msg_tx, mut msg_rx) = tokio::sync::mpsc::unbounded_channel::<Msg>();
    let mut w = None;
    if let Some(pipe) = daemon_link().await {
        let (r, mut wr) = tokio::io::split(pipe);
        let ask = Msg::Launch { name: name.clone(), dir: dir.to_string_lossy().into(), prompt: String::new() };
        if wr.write_all(ipc::encode(&ask).as_bytes()).await.is_ok() {
            w = Some(wr);
            tokio::spawn(async move {
                let mut lines = BufReader::new(r).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(m) = ipc::decode(&line) {
                        let _ = msg_tx.send(m);
                    }
                }
            });
        }
    }

    let late = tokio::time::sleep(CONNECT_WITHIN);
    tokio::pin!(late);
    loop {
        tokio::select! {
            status = child.wait() => std::process::exit(status?.code().unwrap_or(0)),
            m = msg_rx.recv() => match m {
                Some(Msg::Info { .. }) | None => break, // linked up, or no daemon
                _ => {}
            },
            _ = &mut late => {
                // Sent without Hello, so it lands in Claude Chat.
                if let Some(wr) = w.as_mut() {
                    let screen = screen_of(std::process::id()).await.map(|s| tail(&s, 12)).unwrap_or_default();
                    let text = format!("La sesión {name} ({}) no se conectó en {} s. Su pantalla:\n{screen}", dir.display(), CONNECT_WITHIN.as_secs());
                    let _ = wr.write_all(ipc::encode(&Msg::Reply { text }).as_bytes()).await;
                }
                break;
            }
        }
    }
    let status = child.wait().await?;
    std::process::exit(status.code().unwrap_or(0));
}

#[cfg(test)]
mod tests {
    use super::*;

    // Read from a Warp tab with `remoteagent screen` (Claude Code 2.1.332).
    const CHANNELS_DIALOG: &str = "  WARNING: Loading development channels
  --dangerously-load-development-channels is for local channel development only. Do not use this option to run channels you have downloaded off the internet.
  Please use --channels to run a list of approved channels.
  Channels: server:remoteagent
  > 1. I am using this for local development
    2. Exit
  Enter to confirm · n to cancel
";

    #[test]
    fn startup_questions() {
        assert!(shows(CHANNELS_DIALOG, CHANNELS_Q));
        assert!(!shows(CHANNELS_DIALOG, TRUST_Q));
        // Only the dialog itself: the title quoted in a conversation is not it.
        assert!(!shows("> WARNING: Loading development channels, what is that?", CHANNELS_Q));
    }

    #[test]
    fn modes() {
        assert!(mode_args("new", None).unwrap().is_empty());
        assert_eq!(mode_args("continue", None).unwrap(), ["-c"]);
        assert_eq!(mode_args("resume", Some("ab-12")).unwrap(), ["-r", "ab-12"]);
        assert!(mode_args("resume", Some("x; rm")).is_err());
        assert!(mode_args("resume", None).is_err());
        assert!(mode_args("otro", None).is_err());
    }

    // Real screens (Claude Code 2026-11, read with `remoteagent screen`).
    const MODEL_MENU: &str = "     https://cmem.ai/pro?from=session-start
▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔ Advisor Tool (experimental) is on and may use more tokens · /advisor ▔
   Select model
   Switch between Claude models. Your pick becomes the default for new sessions. For other/previous model names,
   specify with --model.

     1.  Default (recommended)  Opus 5.5 · Best for everyday, complex tasks
   > 2.  Opus 5.5 √             For complex work and everyday tasks
     3.  Fable 5.2              For your toughest challenges
     4.  Sonnet 5.5             Most efficient for simpler tasks
     5.  Haiku 5.5              Fastest for quick answers
     ▸   More models

   ● High effort ←/→ to adjust

   Enter to set as default · s to use this session only · Esc to cancel
";

    const CONFIG_MENU: &str = "  ⎿  Kept model as Opus 5.5
▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔ ● high · /effort ▔
   Settings  Status   Config   Usage   Stats

   ╭──────────────────────────────────────────────╮
   │ ⌕ Search settings…                           │
   ╰──────────────────────────────────────────────╯

     Auto-compact                                true
   > Idle compaction                             true
     Thinking mode                               true
     Thinking can't be turned off for Opus 5.5
     Prompt suggestions                          true
     ↓ 32 more

   Type to filter · Enter/↓ to select · ↑ to tabs · Esc to clear
";

    const SCROLLED_MENU: &str = "▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
   Select model
   Switch between Claude models. Your pick becomes the default for new sessions. For other/previous model names,
   specify with --model.

   ↑ 3.  Fable 5.2              For your toughest challenges
     4.  Sonnet 5.5             Most efficient for simpler tasks
     5.  Haiku 5.5              Fastest for quick answers
   > ▾   More models
     6.  Fable 5.1              Most capable for your hardest and longest-running tasks
   ↓ 7.  Haiku 4.5              Fastest for quick answers
      … +7 models



   Enter to collapse · Esc to cancel
";

    const TRUST_MENU: &str = "╭──────────────────────────────────────────╮
│ Do you trust the files in this folder?   │
│                                          │
│ ❯ 1. Yes, proceed                        │
│   2. No, exit                            │
╰──────────────────────────────────────────╯
   Enter to confirm · Esc to exit
";

    const PERMISSIONS_MENU: &str = "▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
  Permissions  Recently blocked   Allow   Ask   Deny   Auto mode   Workspace
  Claude Code won't ask before using allowed tools.
  ╭──────────────────────────────────────────╮
  │ ⌕ Search…                                │
  ╰──────────────────────────────────────────╯
  ❯ Add a new rule…
    Bash(ffmpeg:*)
    Bash(ffprobe:*)
  ↓ to navigate · ←/→ to switch · / to search · n to close
";

    #[test]
    fn menus() {
        let m = menu(MODEL_MENU).unwrap();
        assert_eq!(m.numbers, [Some(1), Some(2), Some(3), Some(4), Some(5), None], "{m:?}");
        assert_eq!(m.cursor, 1);
        assert!(m.text.starts_with("Select model\n"), "{}", m.text);
        assert!(m.text.contains("\n    1. Default (recommended)  Opus 5.5 · Best"), "{}", m.text);
        assert!(m.text.contains("\n→ 2. Opus 5.5 √  For complex"), "{}", m.text);
        assert!(m.text.contains("\n    · ▸  More models\n● High effort"), "{}", m.text);
        assert!(m.text.ends_with("Esc to cancel"));

        // Unnumbered list. "↓ 32 more" is not an option; the note in the option column counts as
        // one (pick() re-reads the cursor and corrects for it).
        let c = menu(CONFIG_MENU).unwrap();
        assert_eq!((c.cursor, c.numbers.len()), (1, 5));
        assert!(c.text.contains("→ 2. Idle compaction  true"), "{}", c.text);
        assert!(c.text.contains("↓ 32 more") && !c.text.contains(". ↓"), "{}", c.text);

        let t = menu(TRUST_MENU).unwrap();
        assert_eq!((t.numbers.len(), t.cursor), (2, 0));

        // Scrolled, expanded list: arrows on the edge options, own numbers skip "More models".
        let s = menu(SCROLLED_MENU).unwrap();
        assert_eq!(s.numbers, [Some(3), Some(4), Some(5), None, Some(6), Some(7)], "{}", s.text);
        assert_eq!(s.cursor, 3);
        assert!(s.text.contains("    3. Fable 5.2") && s.text.contains("→ · ▾  More models") && s.text.contains("… +7 models"), "{}", s.text);
        assert!(t.text.contains("→ 1. Yes, proceed\n    2. No, exit"), "{}", t.text);

        // Footer without Esc / Enter.
        let p = menu(PERMISSIONS_MENU).unwrap();
        assert_eq!((p.cursor, p.numbers.len()), (0, 3));
        assert!(p.text.contains("→ 1. Add a new rule…"), "{}", p.text);

        // Input box open below an old hint: no menu.
        let closed = format!("{MODEL_MENU}────\n> \n────\n  status line\n");
        assert!(menu(&closed).is_none());
        assert!(menu("hello\n> \n").is_none());
    }

    // /usage while it still scans, below older output (Claude Code 2026-11).
    const USAGE_PANEL: &str = "✻ Brewed for 11s · done 11:43 a.m.
▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
  Settings  Status   Config   Usage   Stats

  Current session
  ███████████████▌                                   31% used
  Resets 2:40pm (America/Bogota)

  Current week (all models)
  ███████████████████████████                        54% used
  Resets Nov 30, 3pm (America/Bogota)

  What's contributing to your usage?
  Approximate · sessions on this computer only
  · Scanning local sessions…
                                                                                  ↓
";

    const STATS_PANEL: &str = "▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
  Settings  Status   Config   Usage   Stats
   Overview   Models
      Nov Dec Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov
  Mon ···········░··▒·░▒▒▒▓▒█▓·······················░██▓▓
      ···········░·▒░░▒·░▒▓███·······················▓░▓██
  Favorite model: Opus 5.5        Total tokens: 11.0b
";

    const HELP_PANEL: &str = "▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
  Help  General   Commands   Custom commands
  Shortcuts
  ! for shell mode        esc esc to clear input             ctrl+shift+- to undo
  ←/→ to switch · Esc to close
";

    #[test]
    fn panels() {
        let (t, loading) = panel(USAGE_PANEL).unwrap();
        assert!(loading);
        assert!(t.starts_with("Settings  Status  Config  Usage  Stats\nCurrent session\n31% used\nResets 2:40pm"), "{t}");
        assert!(t.contains("54% used") && !t.contains('█') && !t.contains('↓'), "{t}");
        let loaded = USAGE_PANEL.replace("· Scanning local sessions…", "75%  Start fresh when you switch tasks · run /clear");
        assert!(!panel(&loaded).unwrap().1);

        let (s, loading) = panel(STATS_PANEL).unwrap();
        assert!(!loading);
        assert!(!s.contains("···") && s.ends_with("Favorite model: Opus 5.5  Total tokens: 11.0b"), "{s}");
        assert!(panel("▔▔▔▔\n  Settings  Status\n  ✽ Loading your Claude Code stats…\n").unwrap().1);

        // Not a menu (no cursor), but a panel.
        assert!(menu(HELP_PANEL).is_none() && panel(HELP_PANEL).is_some());

        // Dialogs with a cursor are menus, and a closed panel leaves the input box below it.
        for m in [MODEL_MENU, CONFIG_MENU, SCROLLED_MENU, PERMISSIONS_MENU] {
            assert!(panel(m).is_none());
        }
        assert!(panel(&format!("{USAGE_PANEL}  ⎿  Settings dialog dismissed\n────\n❯\n────\n  status line\n")).is_none());
        assert!(panel("  ⎿  Context usage\n     ⛁ ⛁ ⛶   Opus 5.5\n────\n❯\n────\n").is_none());
    }

    #[test]
    fn key_specs() {
        assert_eq!(parse_keys("abajo, Abajo enter").unwrap().len(), 3);
        assert_eq!(parse_keys("Arriba, arriba. Enter.").unwrap().len(), 3);
        assert_eq!(parse_keys("ab ar iz de esc").unwrap().len(), 5);
        assert_eq!(parse_keys("2").unwrap(), vec![vec![(0, 0, '2' as u16)]]);
        assert!(parse_keys("abajo por favor").is_none());
        assert!(parse_keys("  ").is_none());
    }

    #[test]
    fn inputs() {
        assert_eq!(parse_input("2"), Some(Input::Pick(2)));
        assert_eq!(parse_input("Dos."), Some(Input::Pick(2)));
        assert_eq!(parse_input("la opción tres"), Some(Input::Pick(3)));
        assert_eq!(parse_input("Dos, enter."), Some(Input::Pick(2)));
        assert_eq!(parse_input("2 enter"), Some(Input::Pick(2)));
        assert_eq!(parse_input("2 ab"), Some(Input::Keys("2 ab".into())));
        assert_eq!(parse_input("Ab, ab, Enter."), Some(Input::Keys("ab ab enter".into())));
        assert_eq!(parse_input("ok"), Some(Input::Keys("ok".into())));
        assert_eq!(parse_input("dos cosas"), None);
        assert_eq!(parse_input("la"), None);
        assert_eq!(squeeze("a     b  c"), "a  b  c");
    }

    #[test]
    fn toml_uses_literal_strings() {
        let t = tab_toml("remoteagent-1", Path::new(r"C:\Users\x\Mi Proyecto"), Path::new(r"C:\b\remoteagent.exe"), &["-c".into()]).unwrap();
        assert!(t.contains(r"directory = 'C:\Users\x\Mi Proyecto'"));
        assert!(t.contains(r#"commands = ['& "C:\b\remoteagent.exe" start -c; exit']"#));
        assert!(tab_toml("n", Path::new(r"C:\it's"), Path::new("x"), &[]).is_err());
    }
}
