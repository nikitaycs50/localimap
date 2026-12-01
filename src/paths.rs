//! Locations of LocalIMAP's files. Everything lives under one "home"
//! directory so that a backup is as simple as copying that folder.

use std::path::PathBuf;

/// Root directory. Override with `LOCALIMAP_HOME`.
///
/// * macOS: `~/Library/Application Support/LocalIMAP`
/// * Linux: `$XDG_DATA_HOME/localimap` (usually `~/.local/share/localimap`)
pub fn home() -> PathBuf {
    if let Some(h) = std::env::var_os("LOCALIMAP_HOME") {
        if !h.is_empty() {
            return PathBuf::from(h);
        }
    }
    let base = directories::BaseDirs::new().map(|b| b.data_dir().to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
    if cfg!(target_os = "macos") {
        base.join("LocalIMAP")
    } else {
        base.join("localimap")
    }
}

pub fn config_file() -> PathBuf {
    home().join("config.toml")
}

pub fn database() -> PathBuf {
    home().join("localimap.db")
}

pub fn default_mail_dir() -> PathBuf {
    home().join("mail")
}

pub fn tls_dir() -> PathBuf {
    home().join("tls")
}

pub fn log_dir() -> PathBuf {
    home().join("logs")
}

pub fn log_file() -> PathBuf {
    log_dir().join("localimap.log")
}

/// Unix socket used by the CLI/TUI to talk to the server. Socket paths are
/// limited to ~104 bytes, so very long home paths fall back to the temp dir.
pub fn control_socket() -> PathBuf {
    let p = home().join("localimap.sock");
    if p.as_os_str().len() < 100 {
        return p;
    }
    // FNV-1a hash of the home path keeps the name unique per home.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in home().to_string_lossy().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    std::env::temp_dir().join(format!("localimap-{h:016x}.sock"))
}

pub fn pid_file() -> PathBuf {
    home().join("localimap.pid")
}

pub fn ensure_home() -> std::io::Result<()> {
    let h = home();
    std::fs::create_dir_all(&h)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&h, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}
