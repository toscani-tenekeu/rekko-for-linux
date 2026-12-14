//! The recorder: one `gst-launch-1.0` process per take, plus screenshots.
//! Phases: idle → preparing (system dialog on Wayland) → ready (countdown in the
//! UI) → recording → stopping → idle.

use crate::library::{self, Saved};
use crate::portal::Cast;
use crate::system;
use image::DynamicImage;
use rekko_core::pipeline::{self, Source};
use rekko_core::{plan, Plan, Screen, Settings};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Preparing,
    Ready,
    Recording,
    Stopping,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Preparing => "preparing",
            Phase::Ready => "ready",
            Phase::Recording => "recording",
            Phase::Stopping => "stopping",
        }
    }
}

struct Take {
    child: Child,
    path: PathBuf,
    started: Instant,
    log: Arc<Mutex<String>>,
}

#[derive(Default)]
struct Inner {
    phase: Option<Phase>,
    plan: Option<Plan>,
    cast: Option<Cast>,
    take: Option<Take>,
    last_saved: Option<Saved>,
    /// Shown once by `status`.
    error: Option<String>,
    last_shot: Option<Saved>,
    shooting: bool,
    crop: Option<DynamicImage>,
}

#[derive(Default)]
pub struct Engine(Mutex<Inner>);

type Res<T> = Result<T, String>;

fn stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H-%M-%S").to_string()
}

/// The last lines GStreamer printed, for an error message.
fn tail(log: &Mutex<String>) -> String {
    let text = log.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let line = text.lines().rev().find(|l| l.contains("ERROR") || l.contains("rror")).or_else(|| text.lines().last()).unwrap_or("").trim().to_string();
    if line.is_empty() {
        "GStreamer stopped.".into()
    } else {
        line.chars().take(300).collect()
    }
}

fn interrupt(child: &Child) {
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGINT);
    }
}

fn kill(mut take: Take) {
    let _ = take.child.kill();
    let _ = take.child.wait();
    let _ = std::fs::remove_file(&take.path);
}

impl Engine {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn phase(&self) -> Phase {
        self.lock().phase.unwrap_or(Phase::Idle)
    }

    fn set_phase(&self, p: Phase) {
        self.lock().phase = Some(p);
    }

    /// Asks for the screen (on Wayland, the system dialog) and keeps the plan ready.
    pub async fn prepare(&self, settings: &Settings, desktop: Screen) -> Res<Value> {
        {
            let mut g = self.lock();
            if g.phase.unwrap_or(Phase::Idle) != Phase::Idle {
                return Err("Rekko is already recording.".into());
            }
            g.phase = Some(Phase::Preparing);
        }
        let result = async {
            if !system::gstreamer() {
                return Err("GStreamer isn't installed. Install the gstreamer1.0-tools package (gstreamer1 on Fedora).".to_string());
            }
            let enc = system::encoders();
            let mut screen = desktop;
            let mut cast = None;
            if settings.video && system::wayland() {
                let c = Cast::start().await?;
                if let Some((w, h)) = c.size {
                    screen = Screen { width: w, height: h, density_dpi: desktop.density_dpi };
                }
                cast = Some(c);
            }
            let p = plan(settings, screen, enc.h265, &stamp());
            // Fails early when an encoder is missing.
            pipeline::describe(&p, Source::X11, &enc, &system::inputs(), "/dev/null")?;
            Ok((p, cast))
        }
        .await;
        let mut g = self.lock();
        match result {
            Ok((p, cast)) => {
                log::info!("plan: {p:?}");
                g.plan = Some(p);
                g.cast = cast;
                g.phase = Some(Phase::Ready);
                Ok(json!({}))
            }
            Err(e) => {
                g.phase = Some(Phase::Idle);
                Err(e)
            }
        }
    }

    /// Starts the take. Answers the status.
    pub async fn begin(&self) -> Res<Value> {
        let (plan, node) = {
            let g = self.lock();
            if g.phase != Some(Phase::Ready) {
                return Err("Nothing to start.".into());
            }
            (g.plan.clone().ok_or("Nothing to start.")?, g.cast.as_ref().map(|c| c.node))
        };
        let fd = match (plan.video, node) {
            (true, Some(_)) => {
                let cast = self.lock().cast.take();
                let cast = cast.ok_or("The screen sharing ended.")?;
                let fd = cast.remote().await;
                self.lock().cast = Some(cast);
                Some(fd?)
            }
            _ => None,
        };
        let enc = system::encoders();
        let dir = if plan.video { system::videos_dir() } else { system::music_dir() };
        std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
        let path = dir.join(format!("Rekko {}.{}", stamp(), pipeline::extension(plan.video, &enc)));
        let source = match node {
            Some(node) => Source::PipeWire { node },
            None => Source::X11,
        };
        let desc = pipeline::describe(&plan, source, &enc, &system::inputs(), &path.to_string_lossy())?;
        log::info!("gst-launch-1.0 -e {desc}");

        let mut cmd = Command::new("gst-launch-1.0");
        cmd.arg("-e").args(pipeline::args(&desc)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(fd) = &fd {
            use std::os::fd::AsRawFd;
            let raw = fd.as_raw_fd();
            unsafe {
                cmd.pre_exec(move || {
                    if libc::dup2(raw, 3) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        let mut child = cmd.spawn().map_err(|e| format!("Couldn't start GStreamer: {e}"))?;
        drop(fd);
        let log = Arc::new(Mutex::new(String::new()));
        for out in [child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>)].into_iter().flatten() {
            let log = log.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    let mut l = log.lock().unwrap_or_else(|e| e.into_inner());
                    l.push_str(&line);
                    l.push('\n');
                    if l.len() > 8000 {
                        let cut = l.len() - 4000;
                        let cut = (cut..l.len()).find(|&i| l.is_char_boundary(i)).unwrap_or(0);
                        l.drain(..cut);
                    }
                }
            });
        }
        // A broken pipeline stops at once: say why instead of recording nothing.
        tokio::time::sleep(Duration::from_millis(900)).await;
        if let Ok(Some(_)) = child.try_wait() {
            let why = tail(&log);
            let _ = std::fs::remove_file(&path);
            let mut g = self.lock();
            g.phase = Some(Phase::Idle);
            g.cast = None;
            g.plan = None;
            return Err(format!("Recording couldn't start: {why}"));
        }
        let mut g = self.lock();
        g.take = Some(Take { child, path, started: Instant::now(), log });
        g.phase = Some(Phase::Recording);
        Ok(json!({ "phase": "recording", "elapsedMs": 0 }))
    }

    /// Stops and saves.
    pub async fn stop(&self) -> Res<Saved> {
        let take = {
            let mut g = self.lock();
            if g.phase != Some(Phase::Recording) {
                return Err("Nothing is recording.".into());
            }
            g.phase = Some(Phase::Stopping);
            g.take.take()
        };
        let Some(mut take) = take else {
            self.set_phase(Phase::Idle);
            return Err("Nothing is recording.".into());
        };
        let elapsed = take.started.elapsed().as_millis() as u64;
        interrupt(&take.child);
        let (take, finished) = tauri::async_runtime::spawn_blocking(move || {
            let start = Instant::now();
            loop {
                if let Ok(Some(_)) = take.child.try_wait() {
                    return (take, true);
                }
                if start.elapsed() > Duration::from_secs(20) {
                    let _ = take.child.kill();
                    let _ = take.child.wait();
                    return (take, false);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        })
        .await
        .map_err(|e| e.to_string())?;
        let mut g = self.lock();
        g.phase = Some(Phase::Idle);
        g.cast = None;
        g.plan = None;
        let size = std::fs::metadata(&take.path).map(|m| m.len()).unwrap_or(0);
        if size == 0 {
            let _ = std::fs::remove_file(&take.path);
            return Err(format!("Nothing was recorded: {}", tail(&take.log)));
        }
        if !finished {
            log::warn!("GStreamer didn't finish in time");
        }
        let d = library::duration_of(&take.path);
        let s = library::saved(&take.path, if d > 0 { d } else { elapsed });
        g.last_saved = Some(s.clone());
        Ok(s)
    }

    /// Throws the take (or the prepared capture) away.
    pub fn cancel(&self) -> Value {
        let mut g = self.lock();
        if let Some(t) = g.take.take() {
            kill(t);
        }
        g.cast = None;
        g.plan = None;
        g.phase = Some(Phase::Idle);
        json!({ "phase": "idle", "elapsedMs": 0 })
    }

    /// Throws the take away and keeps the capture ready for a new one.
    pub fn restart(&self) -> Res<Value> {
        let mut g = self.lock();
        if g.phase != Some(Phase::Recording) {
            return Err("Nothing is recording.".into());
        }
        if let Some(t) = g.take.take() {
            kill(t);
        }
        g.phase = Some(Phase::Ready);
        Ok(json!({ "phase": "ready", "elapsedMs": 0 }))
    }

    pub fn status(&self) -> Value {
        let mut g = self.lock();
        // GStreamer stopped by itself (a device went away, the screen sharing ended).
        if g.phase == Some(Phase::Recording) {
            let ended = g.take.as_mut().map(|t| matches!(t.child.try_wait(), Ok(Some(_)))).unwrap_or(true);
            if ended {
                if let Some(t) = g.take.take() {
                    let size = std::fs::metadata(&t.path).map(|m| m.len()).unwrap_or(0);
                    let d = library::duration_of(&t.path);
                    if size > 0 && d > 0 {
                        g.last_saved = Some(library::saved(&t.path, d));
                        g.error = Some("Recording stopped by itself; what was recorded is saved.".into());
                    } else {
                        let _ = std::fs::remove_file(&t.path);
                        g.error = Some(format!("Recording stopped: {}", tail(&t.log)));
                    }
                }
                g.phase = Some(Phase::Idle);
                g.cast = None;
                g.plan = None;
            }
        }
        let phase = g.phase.unwrap_or(Phase::Idle);
        let elapsed = match (&g.take, phase) {
            (Some(t), Phase::Recording | Phase::Stopping) => t.started.elapsed().as_millis() as u64,
            _ => 0,
        };
        let mut v = json!({ "phase": phase.name(), "elapsedMs": elapsed, "shooting": g.shooting, "crop": g.crop.is_some() });
        if let Some(s) = &g.last_saved {
            v["lastSaved"] = json!(s);
        }
        if let Some(e) = g.error.take() {
            v["error"] = json!(e);
        }
        if let Some(s) = g.last_shot.take() {
            v["lastShot"] = json!(s);
        }
        v
    }

    pub fn recording(&self) -> bool {
        matches!(self.phase(), Phase::Recording | Phase::Preparing | Phase::Ready | Phase::Stopping)
    }

    // ---------- screenshots ----------

    pub fn start_shot(&self) -> Res<()> {
        let mut g = self.lock();
        if g.phase.unwrap_or(Phase::Idle) != Phase::Idle {
            return Err("Stop the recording first.".into());
        }
        if g.shooting {
            return Err("Taking a screenshot…".into());
        }
        g.shooting = true;
        Ok(())
    }

    /// Keeps a screenshot: saved at once, or kept for choosing its area.
    pub fn finish_shot(&self, img: Result<DynamicImage, String>, area: bool) -> Res<()> {
        let mut g = self.lock();
        g.shooting = false;
        let img = img?;
        if area {
            g.crop = Some(img);
        } else {
            let s = save_png(&img)?;
            g.last_shot = Some(s);
        }
        Ok(())
    }

    pub fn crop_preview(&self) -> Res<Value> {
        let g = self.lock();
        let img = g.crop.as_ref().ok_or("No screenshot is waiting.")?;
        Ok(json!({ "url": library::preview(img, 1280)?, "width": img.width(), "height": img.height() }))
    }

    pub fn crop_save(&self, x: f64, y: f64, w: f64, h: f64) -> Res<Saved> {
        let mut g = self.lock();
        let img = g.crop.as_ref().ok_or("No screenshot is waiting.")?;
        let (iw, ih) = (img.width() as f64, img.height() as f64);
        let px = (x * iw).round().clamp(0.0, iw - 1.0) as u32;
        let py = (y * ih).round().clamp(0.0, ih - 1.0) as u32;
        let pw = ((w * iw).round() as u32).clamp(1, img.width() - px);
        let ph = ((h * ih).round() as u32).clamp(1, img.height() - py);
        let part = img.crop_imm(px, py, pw, ph);
        let s = save_png(&part)?;
        g.crop = None;
        Ok(s)
    }

    pub fn crop_discard(&self) {
        self.lock().crop = None;
    }
}

fn save_png(img: &DynamicImage) -> Res<Saved> {
    let dir = system::pictures_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    let mut path = dir.join(format!("Rekko {}.png", stamp()));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("Rekko {} ({n}).png", stamp()));
        n += 1;
    }
    img.save_with_format(&path, image::ImageFormat::Png).map_err(|e| format!("Couldn't save the screenshot: {e}"))?;
    Ok(library::saved(&path, 0))
}

/// The whole screen as a picture: the portal on Wayland, X11 directly otherwise.
pub async fn grab() -> Res<DynamicImage> {
    if system::wayland() {
        let file = crate::portal::screenshot().await?;
        let img = image::open(&file).map_err(|e| format!("Couldn't read the screenshot: {e}"));
        // The portal wrote its own copy; Rekko keeps the one in Pictures/Rekko.
        if !file.starts_with(system::pictures_dir()) {
            let _ = std::fs::remove_file(&file);
        }
        return img;
    }
    let tmp = system::cache_dir().join(format!("shot-{}.png", std::process::id()));
    let _ = std::fs::create_dir_all(system::cache_dir());
    let q = |p: &Path| format!("\"{}\"", p.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\""));
    let desc = format!("ximagesrc num-buffers=1 use-damage=false show-pointer=false ! videoconvert ! pngenc ! filesink location={}", q(&tmp));
    tauri::async_runtime::spawn_blocking(move || library::run_gst(&desc, Duration::from_secs(10)))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("Couldn't take the screenshot: {e}"))?;
    let img = image::open(&tmp).map_err(|e| format!("Couldn't read the screenshot: {e}"));
    let _ = std::fs::remove_file(&tmp);
    img
}
