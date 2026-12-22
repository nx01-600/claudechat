//! Where remoteagent keeps its files (~/.remoteagent, or REMOTEAGENT_HOME) and its settings.

use std::path::PathBuf;

pub fn home() -> PathBuf {
    if let Some(h) = std::env::var_os("REMOTEAGENT_HOME").filter(|h| !h.is_empty()) {
        return PathBuf::from(h);
    }
    dirs::home_dir().unwrap_or_default().join(".remoteagent")
}

pub fn off_file() -> PathBuf {
    home().join("off")
}

pub fn is_off() -> bool {
    off_file().exists()
}

pub fn bin() -> PathBuf {
    home().join("bin").join("remoteagent.exe")
}

pub fn store() -> PathBuf {
    home().join("store")
}

pub fn inbox(session: &str) -> PathBuf {
    home().join("inbox").join(session)
}

pub fn log() -> PathBuf {
    home().join("daemon.log")
}

/// Settings written by `remoteagent setup`: KEY=VALUE lines. Only your Windows account can read
/// your profile folder; environment variables (e.g. from wallenv) take precedence.
pub fn config_file() -> PathBuf {
    home().join("config.env")
}

/// KEY=VALUE lines; blank lines and # comments skipped.
pub fn parse_config(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

/// A setting: the environment first, then config.env. Empty counts as unset.
pub fn setting(name: &str) -> Option<String> {
    if let Ok(v) = std::env::var(name) {
        if !v.is_empty() {
            return Some(v);
        }
    }
    let text = std::fs::read_to_string(config_file()).ok()?;
    parse_config(&text).into_iter().find(|(k, _)| k == name).map(|(_, v)| v).filter(|v| !v.is_empty())
}

/// Full path of a program on PATH (`name` without .exe).
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).flat_map(|d| [d.join(format!("{name}.exe")), d.join(format!("{name}.cmd"))]).find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    #[test]
    fn config_lines() {
        let v = super::parse_config("# c\n\nA=1\n B = x=y \nbad\n");
        assert_eq!(v, vec![("A".into(), "1".into()), ("B".into(), "x=y".into())]);
    }
}
