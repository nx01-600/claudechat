//! Parsing the owner's short answers. Pure logic, so it can be tested.

/// "y abcde" / "no abcde": Claude Code request ids are 5 lowercase letters without "l".
pub fn parse_verdict(text: &str) -> Option<(String, bool)> {
    let mut it = text.split_whitespace();
    let (w, id) = (it.next()?, it.next()?);
    if it.next().is_some() {
        return None;
    }
    let allow = yes_no(w)?;
    let id = id.to_lowercase();
    let valid = id.len() == 5 && id.chars().all(|c| c.is_ascii_lowercase() && c != 'l');
    valid.then_some((id, allow))
}

/// "y abcdf" when "abcde" is pending: a yes/no word plus a near miss of a pending code.
/// Ordinary replies ("y ahora", "no sé") never match, since they are not close to a code.
pub fn verdict_typo<'a>(text: &str, pending: &[&'a str]) -> Option<&'a str> {
    let mut it = text.split_whitespace();
    let (Some(w), Some(code), None) = (it.next(), it.next(), it.next()) else { return None };
    yes_no(w)?;
    let code = code.to_lowercase();
    pending.iter().copied().filter(|p| *p != code).find(|p| edit_distance(&code, p) <= 2 && code.len().abs_diff(p.len()) <= 1)
}

/// A bare yes or no ("si", "Sí.", "no").
pub fn yes_no(w: &str) -> Option<bool> {
    match w.trim().trim_end_matches(['.', '!']).to_lowercase().as_str() {
        "y" | "yes" | "si" | "sí" | "s" | "dale" | "ok" => Some(true),
        "n" | "no" => Some(false),
        _ => None,
    }
}

/// "activate" / "deactivate" in the Claude Chat room: the on/off switch from the phone.
pub fn hub_switch(w: &str) -> Option<bool> {
    match w.trim().trim_end_matches(['.', '!']).to_lowercase().as_str() {
        "activate" | "activar" => Some(true),
        "deactivate" | "desactivar" => Some(false),
        _ => None,
    }
}

/// Edits (insert, delete, replace) to turn `a` into `b`.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != *cb)).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// The candidate closest to a mistyped word, if it is close enough to be what was meant.
pub fn suggest<'a>(word: &str, candidates: &[&'a str]) -> Option<&'a str> {
    let w = word.trim().to_lowercase();
    let max = if w.chars().count() <= 4 { 1 } else { 2 };
    candidates.iter().map(|c| (edit_distance(&w, c), *c)).filter(|(d, _)| *d > 0 && *d <= max).min_by_key(|(d, _)| *d).map(|(_, c)| c)
}

/// A one-word message that looks like a misspelled activate/deactivate.
pub fn hub_switch_typo(w: &str) -> Option<&'static str> {
    let w = w.trim().trim_end_matches(['.', '!']);
    if w.contains(char::is_whitespace) || hub_switch(w).is_some() {
        return None;
    }
    suggest(w, &["activate", "deactivate", "activar", "desactivar"])
}

/// Phone commands that start with "!", answered by remoteagent itself.
#[derive(Debug, PartialEq)]
pub enum Bang {
    Screen,
    Help,
    /// Not a command; the closest one, if any.
    Unknown(Option<&'static str>),
}

/// "!pantalla", "!ayuda"... None if the message is not a lone "!word".
pub fn bang(text: &str) -> Option<Bang> {
    let t = text.trim().to_lowercase();
    let word = t.strip_prefix('!')?;
    if word.is_empty() || word.contains(char::is_whitespace) || !word.chars().all(char::is_alphanumeric) {
        return None;
    }
    Some(match word {
        "pantalla" | "screen" => Bang::Screen,
        "ayuda" | "help" | "comandos" => Bang::Help,
        w => Bang::Unknown(suggest(w, &["pantalla", "ayuda"]).map(|c| if c == "pantalla" { "!pantalla" } else { "!ayuda" })),
    })
}

/// "/start" (Telegram sends it when a bot is opened), "/ayuda", "ayuda": the phone help.
pub fn is_help(text: &str) -> bool {
    let t = text.trim().trim_end_matches(['.', '?', '!']).to_lowercase();
    let t = t.split('@').next().unwrap_or_default();
    matches!(t, "/start" | "/ayuda" | "ayuda" | "/comandos" | "comandos")
}

/// What "!ayuda" answers.
pub const PHONE_HELP: &str = "Comandos de remoteagent:
- Escribe normal (o manda un audio) y le llega a Claude.
- /comando (ej. /model, /compact, /clear): se escribe en la terminal de la sesión. Si abre un menú, responde con el número o con ar/ab/enter/esc.
- !pantalla: el final de la terminal de la sesión.
- y <código> / n <código>: permitir o negar un permiso que pidió Claude.
- En Claude Chat: activate / deactivate lo enciende o apaga; pídele abrir, cerrar o listar sesiones.
- Archivos: mándalos y quedan en la carpeta de la sesión.";

/// What to do with a session's text or voice message, given whether it parses as a menu answer,
/// whether a menu was shown there lately (MENU_GRACE) and whether one is on screen now.
#[derive(Debug, PartialEq)]
pub enum MenuRoute {
    /// Press it in the menu.
    Press,
    /// A menu answer, but the menu is gone: drop it with a notice.
    HoldClosed,
    /// The menu is open and this is not an answer: Claude could not read it until the menu
    /// closes (it would arrive later as if just sent), so drop it with a notice.
    HoldUnclear,
    /// An ordinary message for Claude.
    Deliver,
}

pub fn menu_route(answer: bool, recent: bool, open: bool) -> MenuRoute {
    match (answer, recent, open) {
        (true, _, true) => MenuRoute::Press,
        (true, true, false) => MenuRoute::HoldClosed,
        (false, true, true) => MenuRoute::HoldUnclear,
        _ => MenuRoute::Deliver,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_routes() {
        use MenuRoute::*;
        assert_eq!(menu_route(true, false, true), Press); // menu opened at the PC
        assert_eq!(menu_route(true, true, true), Press);
        assert_eq!(menu_route(true, true, false), HoldClosed); // "enter" after the menu closed
        assert_eq!(menu_route(false, true, true), HoldUnclear); // "entrar" with the menu open
        assert_eq!(menu_route(false, true, false), Deliver);
        assert_eq!(menu_route(true, false, false), Deliver); // "ok" long after any menu
        assert_eq!(menu_route(false, false, true), Deliver);
    }

    #[test]
    fn switch_words() {
        assert_eq!(hub_switch(" Activate. "), Some(true));
        assert_eq!(hub_switch("deactivate"), Some(false));
        assert_eq!(hub_switch("activate el modo oscuro"), None);
    }

    #[test]
    fn suggestions() {
        assert_eq!(edit_distance("pantala", "pantalla"), 1);
        assert_eq!(suggest("doctr", &["doctor", "status"]), Some("doctor"));
        assert_eq!(suggest("xyz", &["doctor", "status"]), None);
        assert_eq!(suggest("doctor", &["doctor"]), None, "exact is not a typo");
        assert_eq!(hub_switch_typo("activte"), Some("activate"));
        assert_eq!(hub_switch_typo("activate"), None);
        assert_eq!(hub_switch_typo("hola"), None);
        assert_eq!(hub_switch_typo("activa todo"), None);
        assert!(is_help("/start") && is_help("/start@mybot") && is_help("Ayuda?"));
        assert!(!is_help("/help") && !is_help("ayuda con esto"));
        assert_eq!(bang("!Pantalla"), Some(Bang::Screen));
        assert_eq!(bang("!help"), Some(Bang::Help));
        assert_eq!(bang("!pantala"), Some(Bang::Unknown(Some("!pantalla"))));
        assert_eq!(bang("!zzz"), Some(Bang::Unknown(None)));
        assert_eq!(bang("!!!"), None);
        assert_eq!(bang("hola!"), None);
        assert_eq!(bang("! ojo con eso"), None);
    }

    #[test]
    fn verdicts() {
        assert_eq!(parse_verdict("y abcde"), Some(("abcde".into(), true)));
        assert_eq!(parse_verdict("Sí ABCDE"), Some(("abcde".into(), true)));
        assert_eq!(parse_verdict("no abcde"), Some(("abcde".into(), false)));
        assert_eq!(parse_verdict("y abcdl"), None);
        assert_eq!(parse_verdict("y abcde más"), None);
        assert_eq!(parse_verdict("hola mundo"), None);
        assert_eq!(yes_no("Sí."), Some(true));
        assert_eq!(yes_no("no"), Some(false));
        assert_eq!(yes_no("hola"), None);
        assert_eq!(verdict_typo("y abcdf", &["abcde"]), Some("abcde"));
        assert_eq!(verdict_typo("si abcd", &["abcde"]), Some("abcde"));
        assert_eq!(verdict_typo("y ahora", &["abcde"]), None);
        assert_eq!(verdict_typo("no sé", &["abcde"]), None);
        assert_eq!(verdict_typo("ok gracias", &["abcde"]), None);
        assert_eq!(verdict_typo("y abcdf", &[]), None);
    }
}
