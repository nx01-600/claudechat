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
        "activate" => Some(true),
        "deactivate" => Some(false),
        _ => None,
    }
}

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
    }
}
