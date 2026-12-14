//! The recordings on disk: videos in ~/Videos/Rekko, sound in ~/Music/Rekko and
//! screenshots in ~/Pictures/Rekko.

use crate::system;
use base64::Engine as _;
use serde::Serialize;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

const VIDEO: [&str; 3] = ["mp4", "webm", "mkv"];
const SOUND: [&str; 4] = ["m4a", "ogg", "opus", "mp3"];
const IMAGE: [&str; 3] = ["png", "jpg", "jpeg"];

/// One file, as the UI lists it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: i64,
    pub name: String,
    pub size: u64,
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    pub date_ms: u64,
    pub audio: bool,
    pub image: bool,
    #[serde(skip)]
    pub path: PathBuf,
}

/// What the UI gets for a finished recording or screenshot.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub id: i64,
    pub name: String,
    pub duration_ms: u64,
    pub size: u64,
}

/// A stable number for a file, small enough for JavaScript.
pub fn id_of(path: &Path) -> i64 {
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    (h.finish() & ((1u64 << 52) - 1)) as i64
}

fn ext(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

pub fn is_image(path: &Path) -> bool {
    IMAGE.contains(&ext(path).as_str())
}

pub fn duration_of(path: &Path) -> u64 {
    match ext(path).as_str() {
        "mp4" | "m4a" => rekko_core::mp4::duration_ms(path).unwrap_or(0),
        _ => 0,
    }
}

pub fn saved(path: &Path, duration_ms: u64) -> Saved {
    Saved {
        id: id_of(path),
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        duration_ms,
        size: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
    }
}

/// Every recording and screenshot, newest first.
pub fn list() -> Vec<Item> {
    let mut items = Vec::new();
    for (dir, kinds) in [(system::videos_dir(), &VIDEO[..]), (system::music_dir(), &SOUND[..]), (system::pictures_dir(), &IMAGE[..])] {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let path = e.path();
            let x = ext(&path);
            if !kinds.contains(&x.as_str()) {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            if !meta.is_file() || meta.len() == 0 {
                continue;
            }
            let image = IMAGE.contains(&x.as_str());
            let (width, height) = if image { image::image_dimensions(&path).unwrap_or((0, 0)) } else { (0, 0) };
            items.push(Item {
                id: id_of(&path),
                name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                size: meta.len(),
                duration_ms: if image { 0 } else { duration_of(&path) },
                width,
                height,
                date_ms: meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0),
                audio: SOUND.contains(&x.as_str()),
                image,
                path,
            });
        }
    }
    items.sort_by(|a, b| b.date_ms.cmp(&a.date_ms));
    items
}

fn jpeg_data_url(img: &image::DynamicImage, max: u32) -> Result<String, String> {
    let small = if img.width() > max || img.height() > max { img.thumbnail(max, max) } else { img.clone() };
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(small.to_rgb8())
        .write_to(&mut out, image::ImageFormat::Jpeg)
        .map_err(|e| e.to_string())?;
    Ok(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(out.into_inner())))
}

pub fn preview(img: &image::DynamicImage, max: u32) -> Result<String, String> {
    jpeg_data_url(img, max)
}

/// Runs a short GStreamer job, giving up after `limit`.
pub fn run_gst(desc: &str, limit: Duration) -> Result<(), String> {
    let mut child = Command::new("gst-launch-1.0")
        .arg("-q")
        .args(rekko_core::pipeline::args(desc))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "GStreamer isn't installed (gst-launch-1.0).".to_string())?;
    let start = Instant::now();
    loop {
        if let Ok(Some(s)) = child.try_wait() {
            return if s.success() { Ok(()) } else { Err("GStreamer failed.".into()) };
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err("GStreamer took too long.".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A small picture of a video's first frame or of a screenshot, as a data URL.
pub fn thumbnail(path: &Path) -> Result<String, String> {
    if is_image(path) {
        let img = image::open(path).map_err(|e| e.to_string())?;
        return jpeg_data_url(&img, 320);
    }
    let dir = system::cache_dir().join("thumbs");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    let cached = dir.join(format!("{}-{stamp}.jpg", id_of(path)));
    if !cached.exists() {
        let demux = if ext(path) == "mp4" { "qtdemux" } else { "matroskademux" };
        let q = |p: &Path| format!("\"{}\"", p.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\""));
        let desc = format!(
            "filesrc location={} ! {demux} name=d d.video_0 ! queue ! decodebin ! videoconvert ! videoscale ! video/x-raw,width=320,pixel-aspect-ratio=1/1 ! jpegenc snapshot=true ! filesink location={}",
            q(path),
            q(&cached)
        );
        run_gst(&desc, Duration::from_secs(8))?;
    }
    let img = image::open(&cached).map_err(|e| e.to_string())?;
    jpeg_data_url(&img, 320)
}
