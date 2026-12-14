//! What this computer offers: the desktop session, GStreamer's encoders, the
//! sound devices and the folders Rekko saves to.

use rekko_core::pipeline::Inputs;
use rekko_core::Encoders;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// True on a Wayland session, where capture goes through the desktop portal.
pub fn wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var("XDG_SESSION_TYPE").map(|s| s == "wayland").unwrap_or(false)
}

pub fn session_name() -> &'static str {
    if wayland() {
        "Wayland"
    } else {
        "X11"
    }
}

fn has_element(name: &str) -> bool {
    Command::new("gst-inspect-1.0")
        .args(["--exists", name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// True when `gst-launch-1.0` can be run.
pub fn gstreamer() -> bool {
    static G: OnceLock<bool> = OnceLock::new();
    *G.get_or_init(|| Command::new("gst-launch-1.0").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok())
}

/// The encoders GStreamer has, looked up once.
pub fn encoders() -> Encoders {
    static E: OnceLock<Encoders> = OnceLock::new();
    E.get_or_init(|| {
        let found: Vec<&str> = Encoders::PROBE.into_iter().filter(|n| has_element(n)).collect();
        let e = Encoders::from_available(|n| found.contains(&n));
        log::info!("encoders: {e:?}");
        e
    })
    .clone()
}

/// The default microphone and the monitor of the default output.
pub fn inputs() -> Inputs {
    let out = Command::new("pactl").arg("get-default-sink").stderr(Stdio::null()).output();
    let monitor = match out {
        Ok(o) if o.status.success() && !o.stdout.is_empty() => format!("{}.monitor", String::from_utf8_lossy(&o.stdout).trim()),
        _ => "@DEFAULT_MONITOR@".to_string(),
    };
    Inputs { mic: None, monitor }
}

/// "Ubuntu 24.04.1 LTS", from /etc/os-release.
pub fn os_name() -> String {
    let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    text.lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches('"').to_string())
        .unwrap_or_else(|| "Linux".into())
}

fn folder(base: Option<PathBuf>, fallback: &str) -> PathBuf {
    base.unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join(fallback)).join("Rekko")
}

pub fn videos_dir() -> PathBuf {
    folder(dirs::video_dir(), "Videos")
}
pub fn music_dir() -> PathBuf {
    folder(dirs::audio_dir(), "Music")
}
pub fn pictures_dir() -> PathBuf {
    folder(dirs::picture_dir(), "Pictures")
}
pub fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("rekko")
}

/// Opens a file, folder or web address with the desktop's default app.
pub fn open(target: &str) -> Result<(), String> {
    let mut child = Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Couldn't open it: {e}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// The package format this system installs: "deb", "rpm" or "".
pub fn package_kind() -> &'static str {
    if std::path::Path::new("/etc/debian_version").exists() {
        "deb"
    } else if std::path::Path::new("/etc/redhat-release").exists() || std::path::Path::new("/etc/fedora-release").exists() || std::path::Path::new("/etc/SuSE-release").exists() {
        "rpm"
    } else if Command::new("rpm").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false) {
        "rpm"
    } else {
        ""
    }
}
