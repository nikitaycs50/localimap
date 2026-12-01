//! Starting/stopping the background server and "launch at login"
//! integration (launchd on macOS, systemd --user on Linux).

use crate::control::{self, Request};
use crate::paths;
use anyhow::{Context, Result};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const LABEL: &str = "com.localimap.server";
const BREW_LABEL: &str = "homebrew.mxcl.localimap";

fn exe() -> Result<PathBuf> {
    let p = std::env::current_exe()?;
    // Prefer the stable Homebrew symlink over a versioned Cellar path.
    for candidate in
        ["/opt/homebrew/bin/localimap", "/usr/local/bin/localimap", "/home/linuxbrew/.linuxbrew/bin/localimap"]
    {
        let c = PathBuf::from(candidate);
        if p.to_string_lossy().contains("/Cellar/") && c.exists() {
            return Ok(c);
        }
    }
    Ok(p)
}

#[cfg(unix)]
fn uid() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}

fn launch_agents_dir() -> PathBuf {
    directories::BaseDirs::new()
        .map(|b| b.home_dir().join("Library/LaunchAgents"))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn plist_path() -> PathBuf {
    launch_agents_dir().join(format!("{LABEL}.plist"))
}

fn brew_plist_path() -> PathBuf {
    launch_agents_dir().join(format!("{BREW_LABEL}.plist"))
}

fn systemd_unit_path() -> PathBuf {
    directories::BaseDirs::new()
        .map(|b| b.config_dir().join("systemd/user/localimap.service"))
        .unwrap_or_else(|| PathBuf::from("localimap.service"))
}

/// Which login service (if any) manages the server.
#[derive(Debug, Clone, PartialEq)]
pub enum Manager {
    None,
    Launchd(String),
    Homebrew,
    Systemd,
}

pub fn manager() -> Manager {
    if cfg!(target_os = "macos") {
        if plist_path().exists() {
            return Manager::Launchd(LABEL.into());
        }
        if brew_plist_path().exists() {
            return Manager::Homebrew;
        }
    } else if cfg!(target_os = "linux") && systemd_unit_path().exists() {
        return Manager::Systemd;
    }
    Manager::None
}

pub fn launch_at_login_enabled() -> bool {
    manager() != Manager::None
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Install the login service ("launch at login").
pub fn install() -> Result<String> {
    let exe = exe()?;
    if cfg!(target_os = "macos") {
        std::fs::create_dir_all(launch_agents_dir())?;
        paths::ensure_home()?;
        std::fs::create_dir_all(paths::log_dir())?;
        let env = match std::env::var("LOCALIMAP_HOME") {
            Ok(h) if !h.is_empty() => format!(
                "    <key>EnvironmentVariables</key>\n    <dict>\n      <key>LOCALIMAP_HOME</key>\n      <string>{}</string>\n    </dict>\n",
                xml_escape(&h)
            ),
            _ => String::new(),
        };
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
  <dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
      <string>{}</string>
      <string>serve</string>
    </array>
{env}    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
      <key>SuccessfulExit</key>
      <false/>
    </dict>
    <key>ProcessType</key>
    <string>Background</string>
    <key>StandardOutPath</key>
    <string>{}</string>
    <key>StandardErrorPath</key>
    <string>{}</string>
  </dict>
</plist>
"#,
            xml_escape(&exe.display().to_string()),
            xml_escape(&paths::log_dir().join("launchd.log").display().to_string()),
            xml_escape(&paths::log_dir().join("launchd.log").display().to_string()),
        );
        // If a server is already running outside launchd, stop it first.
        if control::is_running() {
            let _ = control::request(&Request::Shutdown);
            wait_until(|| !control::is_running(), Duration::from_secs(5));
        }
        #[cfg(unix)]
        {
            let target = format!("gui/{}", uid());
            let _ = Command::new("launchctl")
                .args(["bootout", &format!("{target}/{LABEL}")])
                .stderr(Stdio::null())
                .status();
            std::fs::write(plist_path(), plist)?;
            let st = Command::new("launchctl")
                .args(["bootstrap", &target, &plist_path().display().to_string()])
                .status()
                .context("running launchctl")?;
            if !st.success() {
                anyhow::bail!("launchctl bootstrap failed");
            }
        }
        wait_until(control::is_running, Duration::from_secs(5));
        Ok(format!("Installed launch agent {} - LocalIMAP now starts at login", plist_path().display()))
    } else if cfg!(target_os = "linux") {
        let unit = format!(
            "[Unit]\nDescription=LocalIMAP local mail server\nAfter=network.target\n\n\
             [Service]\nExecStart={} serve\nRestart=on-failure\n{}\n\
             [Install]\nWantedBy=default.target\n",
            exe.display(),
            std::env::var("LOCALIMAP_HOME")
                .ok()
                .filter(|h| !h.is_empty())
                .map(|h| format!("Environment=LOCALIMAP_HOME={h}\n"))
                .unwrap_or_default()
        );
        if control::is_running() {
            let _ = control::request(&Request::Shutdown);
            wait_until(|| !control::is_running(), Duration::from_secs(5));
        }
        let path = systemd_unit_path();
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(&path, unit)?;
        let _ = Command::new("systemctl").args(["--user", "daemon-reload"]).status();
        let st = Command::new("systemctl").args(["--user", "enable", "--now", "localimap"]).status()?;
        if !st.success() {
            anyhow::bail!("systemctl --user enable failed");
        }
        Ok(format!("Installed systemd user unit {}", path.display()))
    } else {
        anyhow::bail!("launch at login is not supported on this platform yet")
    }
}

pub fn uninstall() -> Result<String> {
    if cfg!(target_os = "macos") {
        #[cfg(unix)]
        {
            let _ = Command::new("launchctl")
                .args(["bootout", &format!("gui/{}/{LABEL}", uid())])
                .stderr(Stdio::null())
                .status();
        }
        let p = plist_path();
        if p.exists() {
            std::fs::remove_file(&p)?;
        }
        Ok("Launch agent removed - LocalIMAP will no longer start at login".into())
    } else if cfg!(target_os = "linux") {
        let _ = Command::new("systemctl").args(["--user", "disable", "--now", "localimap"]).status();
        let p = systemd_unit_path();
        if p.exists() {
            std::fs::remove_file(&p)?;
        }
        let _ = Command::new("systemctl").args(["--user", "daemon-reload"]).status();
        Ok("systemd user unit removed".into())
    } else {
        anyhow::bail!("not supported on this platform")
    }
}

fn wait_until(f: impl Fn() -> bool, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    f()
}

/// Start the server in the background.
pub fn start() -> Result<String> {
    if control::is_running() {
        return Ok("LocalIMAP is already running".into());
    }
    match manager() {
        #[cfg(unix)]
        Manager::Launchd(label) => {
            let target = format!("gui/{}/{label}", uid());
            let ok = Command::new("launchctl").args(["kickstart", &target]).stderr(Stdio::null()).status()?.success();
            if !ok {
                Command::new("launchctl")
                    .args(["bootstrap", &format!("gui/{}", uid()), &plist_path().display().to_string()])
                    .status()?;
            }
        }
        #[cfg(unix)]
        Manager::Homebrew => {
            let target = format!("gui/{}/{BREW_LABEL}", uid());
            let ok = Command::new("launchctl").args(["kickstart", &target]).stderr(Stdio::null()).status()?.success();
            if !ok {
                Command::new("launchctl")
                    .args(["bootstrap", &format!("gui/{}", uid()), &brew_plist_path().display().to_string()])
                    .status()?;
            }
        }
        Manager::Systemd => {
            Command::new("systemctl").args(["--user", "start", "localimap"]).status()?;
        }
        _ => spawn_detached()?,
    }
    if wait_until(control::is_running, Duration::from_secs(8)) {
        Ok("LocalIMAP started".into())
    } else {
        anyhow::bail!("LocalIMAP did not start - see the log at {}", paths::log_file().display())
    }
}

fn spawn_detached() -> Result<()> {
    let mut cmd = Command::new(exe()?);
    cmd.arg("serve").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn().context("starting the server process")?;
    Ok(())
}

pub fn stop() -> Result<String> {
    if !control::is_running() {
        return Ok("LocalIMAP is not running".into());
    }
    if manager() == Manager::Systemd {
        Command::new("systemctl").args(["--user", "stop", "localimap"]).status()?;
    } else {
        control::request(&Request::Shutdown)?;
    }
    if wait_until(|| !control::is_running(), Duration::from_secs(8)) {
        Ok("LocalIMAP stopped".into())
    } else {
        anyhow::bail!("LocalIMAP did not stop in time")
    }
}

pub fn restart() -> Result<String> {
    stop()?;
    std::thread::sleep(Duration::from_millis(300));
    start()
}
