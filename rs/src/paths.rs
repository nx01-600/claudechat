//! Where claudechat keeps its files: ~/.claudechat

use std::path::PathBuf;

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".claudechat")
}

pub fn off_file() -> PathBuf {
    home().join("off")
}

pub fn is_off() -> bool {
    off_file().exists()
}

pub fn bin() -> PathBuf {
    home().join("bin").join("claudechat.exe")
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
