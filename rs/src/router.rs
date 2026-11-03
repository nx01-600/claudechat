//! Routing of messages typed in the General room. Pure logic, no I/O, so it can be tested.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

const STICKY_FOR: Duration = Duration::from_secs(10 * 60);
const MAP_CAP: usize = 500;

/// What a bot message in General points to, so a quote-reply can be routed.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Session(String),
    Perm(String),
    Question,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    /// Deliver these texts, in order, to one session.
    Deliver { session: String, texts: Vec<String> },
    /// Ask which session; options are the online sessions with their numbers.
    Ask { options: Vec<(u32, String)> },
    Verdict { request_id: String, allow: bool },
    ListSessions,
    Sticky { session: String },
    NoSessions,
    /// Answer "?" to something the router cannot use (e.g. "usar x" with x offline).
    Unknown { text: String },
}

#[derive(Default)]
pub struct Router {
    sticky: Option<(String, Instant)>,
    pending: Vec<String>,
    asking: bool,
    targets: HashMap<String, Target>,
    order: VecDeque<String>,
}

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

fn yes_no(w: &str) -> Option<bool> {
    match w.to_lowercase().as_str() {
        "y" | "yes" | "si" | "sí" | "s" => Some(true),
        "n" | "no" => Some(false),
        _ => None,
    }
}

/// Online sessions with the number shown next to their name on the phone.
pub type Online = [(u32, String)];

/// Exact name only ("okun, ..." must not catch "ok, hazlo").
fn find_exact(online: &Online, key: &str) -> Option<String> {
    let key = key.trim().to_lowercase();
    online.iter().find(|(_, s)| s.to_lowercase() == key).map(|(_, s)| s.clone())
}

/// Number, exact name, or a prefix that matches exactly one session ("2", "mayordomo", "may").
fn find(online: &Online, key: &str) -> Option<String> {
    let key = key.trim().to_lowercase();
    if key.is_empty() || key.contains(char::is_whitespace) {
        return None;
    }
    if let Ok(n) = key.parse::<u32>() {
        return online.iter().find(|(num, _)| *num == n).map(|(_, s)| s.clone());
    }
    if let Some(s) = find_exact(online, &key) {
        return Some(s);
    }
    let mut hits = online.iter().filter(|(_, s)| s.to_lowercase().starts_with(&key));
    match (hits.next(), hits.next()) {
        (Some((_, s)), None) => Some(s.clone()),
        _ => None,
    }
}

impl Router {
    /// Remember which session (or permission request) a bot message in General belongs to.
    pub fn remember(&mut self, event_id: String, target: Target) {
        if self.targets.insert(event_id.clone(), target).is_none() {
            self.order.push_back(event_id);
            if self.order.len() > MAP_CAP {
                if let Some(old) = self.order.pop_front() {
                    self.targets.remove(&old);
                }
            }
        }
    }

    /// A session went offline: drop a sticky target pointing to it.
    pub fn forget_session(&mut self, name: &str) {
        if self.sticky.as_ref().is_some_and(|(s, _)| s == name) {
            self.sticky = None;
        }
    }

    fn deliver(&mut self, session: &str, now: Instant, last: Option<String>) -> Action {
        self.sticky = Some((session.to_string(), now));
        let mut texts = std::mem::take(&mut self.pending);
        texts.extend(last);
        self.asking = false;
        Action::Deliver { session: session.to_string(), texts }
    }

    pub fn on_general(&mut self, online: &Online, text: &str, reply_to: Option<&str>, now: Instant) -> Action {
        let t = text.trim();
        let target = reply_to.and_then(|id| self.targets.get(id)).cloned();

        if let Some((request_id, allow)) = parse_verdict(t) {
            return Action::Verdict { request_id, allow };
        }
        if let (Some(Target::Perm(id)), Some(allow)) = (&target, yes_no(t)) {
            return Action::Verdict { request_id: id.clone(), allow };
        }
        let lower = t.to_lowercase();
        if lower == "sesiones" {
            return Action::ListSessions;
        }
        if let Some(name) = lower.strip_prefix("usar ") {
            return match find(online, name) {
                Some(s) => {
                    self.sticky = Some((s.clone(), now));
                    if self.pending.is_empty() {
                        Action::Sticky { session: s }
                    } else {
                        self.deliver(&s, now, None)
                    }
                }
                None => Action::Unknown { text: t.to_string() },
            };
        }
        if online.is_empty() {
            return Action::NoSessions;
        }

        // Answer to "¿A cuál?": a number or a name, typed or as a reply to the question.
        if self.asking || target == Some(Target::Question) {
            if let Some(s) = find(online, t) {
                return self.deliver(&s, now, None);
            }
        }

        let is_online = |s: &str| online.iter().any(|(_, n)| n == s);
        if let Some(Target::Session(s)) = &target {
            if is_online(s) {
                let s = s.clone();
                return self.deliver(&s, now, Some(t.to_string()));
            }
        }
        // "2: ...", "may: ...", "mayordomo: ..." or "mayordomo, ..."
        let picked = t
            .split_once(':')
            .and_then(|(k, rest)| find(online, k).map(|s| (s, rest)))
            .or_else(|| t.split_once(',').and_then(|(k, rest)| find_exact(online, k).map(|s| (s, rest))));
        if let Some((s, rest)) = picked {
            return self.deliver(&s, now, Some(rest.trim().to_string()));
        }
        if online.len() == 1 && !self.asking {
            let s = online[0].1.clone();
            return self.deliver(&s, now, Some(t.to_string()));
        }
        if let Some((s, at)) = self.sticky.clone() {
            if now.duration_since(at) < STICKY_FOR && is_online(&s) && !self.asking {
                return self.deliver(&s, now, Some(t.to_string()));
            }
        }
        self.pending.push(t.to_string());
        self.asking = true;
        Action::Ask { options: online.to_vec() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(v: &[&str]) -> Vec<(u32, String)> {
        v.iter().enumerate().map(|(i, s)| (i as u32 + 1, s.to_string())).collect()
    }

    fn dl(session: &str, texts: &[&str]) -> Action {
        Action::Deliver { session: session.into(), texts: texts.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn verdicts() {
        assert_eq!(parse_verdict("y abcde"), Some(("abcde".into(), true)));
        assert_eq!(parse_verdict("Sí ABCDE"), Some(("abcde".into(), true)));
        assert_eq!(parse_verdict("no abcde"), Some(("abcde".into(), false)));
        assert_eq!(parse_verdict("y abcdl"), None);
        assert_eq!(parse_verdict("y abcde más"), None);
        assert_eq!(parse_verdict("hola mundo"), None);
    }

    #[test]
    fn single_session_goes_straight() {
        let mut r = Router::default();
        assert_eq!(r.on_general(&on(&["okun"]), "hola", None, Instant::now()), dl("okun", &["hola"]));
    }

    #[test]
    fn no_sessions() {
        let mut r = Router::default();
        assert_eq!(r.on_general(&[], "hola", None, Instant::now()), Action::NoSessions);
    }

    #[test]
    fn several_sessions_ask_then_flush_pending() {
        let mut r = Router::default();
        let o = on(&["okun", "web"]);
        let now = Instant::now();
        assert_eq!(r.on_general(&o, "uno", None, now), Action::Ask { options: o.clone() });
        assert_eq!(r.on_general(&o, "dos", None, now), Action::Ask { options: o.clone() });
        assert_eq!(r.on_general(&o, "2", None, now), dl("web", &["uno", "dos"]));
        assert_eq!(r.on_general(&o, "tres", None, now), dl("web", &["tres"]));
        // a bare number is a normal message when nothing was asked
        assert_eq!(r.on_general(&o, "1", None, now), dl("web", &["1"]));
    }

    #[test]
    fn numbers_follow_the_session_not_the_position() {
        let mut r = Router::default();
        let o = vec![(1, "okun".to_string()), (3, "web".to_string())];
        let now = Instant::now();
        assert_eq!(r.on_general(&o, "3: hola", None, now), dl("web", &["hola"]));
        assert_eq!(r.on_general(&o, "1:hola", None, now), dl("okun", &["hola"]));
        assert!(matches!(r.on_general(&o, "usar 2", None, now), Action::Unknown { .. }));
    }

    #[test]
    fn prefixes() {
        let mut r = Router::default();
        let o = on(&["mayordomo", "claudechat", "claudeconnect"]);
        let now = Instant::now();
        assert_eq!(r.on_general(&o, "may: hola", None, now), dl("mayordomo", &["hola"]));
        assert_eq!(r.on_general(&o, "m: hola", None, now), dl("mayordomo", &["hola"]));
        assert_eq!(r.on_general(&o, "claudechat: x", None, now), dl("claudechat", &["x"]));
        // ambiguous prefix: not a target, the whole text stays a message (sticky = claudechat)
        assert_eq!(r.on_general(&o, "claude: x", None, now), dl("claudechat", &["claude: x"]));
        // commas only take exact names
        assert_eq!(r.on_general(&o, "mayordomo, hola", None, now), dl("mayordomo", &["hola"]));
        assert_eq!(r.on_general(&o, "may, hola", None, now), dl("mayordomo", &["may, hola"]));
        // a colon inside a sentence is not a target
        assert_eq!(r.on_general(&o, "mira esto: hola", None, now), dl("mayordomo", &["mira esto: hola"]));
    }

    #[test]
    fn sticky_expires() {
        let mut r = Router::default();
        let o = on(&["okun", "web"]);
        let t0 = Instant::now();
        r.on_general(&o, "usar okun", None, t0);
        let later = t0 + STICKY_FOR + Duration::from_secs(1);
        assert!(matches!(r.on_general(&o, "hola", None, later), Action::Ask { .. }));
    }

    #[test]
    fn reply_routing() {
        let mut r = Router::default();
        let o = on(&["okun", "web"]);
        let now = Instant::now();
        r.remember("$e1".into(), Target::Session("web".into()));
        assert_eq!(r.on_general(&o, "dale", Some("$e1"), now), dl("web", &["dale"]));
        r.forget_session("web");
        assert!(matches!(r.on_general(&o, "x", Some("$missing"), now), Action::Ask { .. }));
    }

    #[test]
    fn permission_reply() {
        let mut r = Router::default();
        r.remember("$p".into(), Target::Perm("abcde".into()));
        let a = r.on_general(&on(&["okun"]), "si", Some("$p"), Instant::now());
        assert_eq!(a, Action::Verdict { request_id: "abcde".into(), allow: true });
    }

    #[test]
    fn usar_flushes_pending_and_unknown_names() {
        let mut r = Router::default();
        let o = on(&["okun", "web"]);
        let now = Instant::now();
        r.on_general(&o, "hola", None, now);
        assert_eq!(r.on_general(&o, "usar ok", None, now), dl("okun", &["hola"]));
        assert!(matches!(r.on_general(&o, "usar nada", None, now), Action::Unknown { .. }));
    }

    #[test]
    fn map_is_capped() {
        let mut r = Router::default();
        for i in 0..(MAP_CAP + 10) {
            r.remember(format!("$e{i}"), Target::Question);
        }
        assert!(!r.targets.contains_key("$e0"));
        assert!(r.targets.contains_key(&format!("$e{}", MAP_CAP + 9)));
    }
}
