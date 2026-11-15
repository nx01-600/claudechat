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

#[cfg(test)]
mod tests {
    use super::*;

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
