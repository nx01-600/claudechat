//! Google Drive sharing through rclone: upload a file and return a share link.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use tokio::process::Command;

const DEFAULT_DIR: &str = "gdrive:Claude/Archivos compartidos";

fn rclone() -> anyhow::Result<PathBuf> {
    if let Ok(p) = std::env::var("REMOTEAGENT_RCLONE") {
        return Ok(p.into());
    }
    let exe = if cfg!(windows) { "rclone.exe" } else { "rclone" };
    if let Some(paths) = std::env::var_os("PATH") {
        if let Some(p) = std::env::split_paths(&paths).map(|d| d.join(exe)).find(|p| p.is_file()) {
            return Ok(p);
        }
    }
    // winget installs it under a versioned folder that is not on PATH until a new shell.
    let pkgs = PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default()).join(r"Microsoft\WinGet\Packages");
    for pkg in std::fs::read_dir(&pkgs).into_iter().flatten().flatten() {
        if pkg.file_name().to_string_lossy().starts_with("Rclone.Rclone") {
            for v in std::fs::read_dir(pkg.path()).into_iter().flatten().flatten() {
                let p = v.path().join(exe);
                if p.is_file() {
                    return Ok(p);
                }
            }
        }
    }
    bail!("rclone not found (install it or set REMOTEAGENT_RCLONE)")
}

/// "20261102-153000-informe.pdf": a timestamp prefix so uploads never overwrite each other.
pub fn remote_name(file: &Path, stamp: &str) -> String {
    let base = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
    format!("{stamp}-{base}")
}

pub async fn share(file: &Path) -> anyhow::Result<String> {
    if !file.is_file() {
        bail!("not a file: {}", file.display());
    }
    let rclone = rclone()?;
    let dir = std::env::var("REMOTEAGENT_DRIVE_DIR").unwrap_or_else(|_| DEFAULT_DIR.into());
    let stamp = chrono_stamp();
    let dest = format!("{dir}/{}", remote_name(file, &stamp));
    let out = Command::new(&rclone).arg("copyto").arg(file).arg(&dest).arg("-q").output().await.context("running rclone")?;
    if !out.status.success() {
        bail!("rclone upload failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let out = Command::new(&rclone).args(["link", &dest, "-q"]).output().await?;
    if !out.status.success() {
        bail!("rclone link failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// UTC time as yyyyMMdd-HHmmss, without a date crate.
fn chrono_stamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // ponytail: UTC civil date from epoch (Howard Hinnant's algorithm); local time not worth a dependency.
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_stamp() {
        assert_eq!(remote_name(Path::new(r"C:\x\informe.pdf"), "20261102-010203"), "20261102-010203-informe.pdf");
        let s = chrono_stamp();
        assert_eq!(s.len(), 15);
        assert!(s.starts_with("20"));
    }
}
