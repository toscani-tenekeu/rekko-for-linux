//! Rekko for Linux. The UI (SolidJS) talks to these Rust commands; Rust owns
//! the settings and the recording plan, and records with GStreamer (X11
//! directly, Wayland through the desktop portal and PipeWire).

mod engine;
mod library;
mod portal;
mod store;
mod system;
mod update;

use engine::Engine;
use rekko_core::{Screen, Settings};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use store::SettingsState;
use tauri::{AppHandle, Manager, State};
use update::UpdateState;

type Res<T> = Result<T, String>;

const SOURCE: &str = "https://github.com/toscani-tenekeu/rekko-for-linux";

/// Ids the UI knows, to the files they stand for.
#[derive(Default)]
struct Files(Mutex<HashMap<i64, PathBuf>>);

impl Files {
    fn path(&self, id: i64) -> Res<PathBuf> {
        if let Some(p) = self.0.lock().unwrap_or_else(|e| e.into_inner()).get(&id) {
            return Ok(p.clone());
        }
        let items = library::list();
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for i in &items {
            map.insert(i.id, i.path.clone());
        }
        map.get(&id).cloned().ok_or_else(|| "That file is gone.".to_string())
    }
}

#[tauri::command]
fn get_settings(state: State<'_, SettingsState>) -> Settings {
    state.get()
}

#[tauri::command]
fn set_settings(app: AppHandle, state: State<'_, SettingsState>, settings: Settings) -> Res<Settings> {
    let s = settings.normalized();
    store::save(&app, &s)?;
    state.set(s.clone());
    Ok(s)
}

#[tauri::command]
fn reset_settings(app: AppHandle, state: State<'_, SettingsState>) -> Res<Settings> {
    let s = Settings::default();
    store::save(&app, &s)?;
    state.set(s.clone());
    Ok(s)
}

/// The whole desktop, in pixels (all monitors together, as X11 captures it).
fn desktop(app: &AppHandle) -> Screen {
    let mut screen = Screen { width: 1920, height: 1080, density_dpi: 96 };
    if let Some(w) = app.get_webview_window("main") {
        if let Ok(monitors) = w.available_monitors() {
            let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
            for m in &monitors {
                let (p, s) = (m.position(), m.size());
                x0 = x0.min(p.x);
                y0 = y0.min(p.y);
                x1 = x1.max(p.x + s.width as i32);
                y1 = y1.max(p.y + s.height as i32);
            }
            if x1 > x0 && y1 > y0 {
                screen.width = (x1 - x0) as u32;
                screen.height = (y1 - y0) as u32;
            }
        }
        if let Ok(Some(m)) = w.primary_monitor() {
            screen.density_dpi = (96.0 * m.scale_factor()).round() as u32;
            if system::wayland() {
                screen.width = m.size().width;
                screen.height = m.size().height;
            }
        }
    }
    screen
}

#[tauri::command]
async fn device_info(app: AppHandle) -> Res<Value> {
    let d = desktop(&app);
    let (enc, gst) = tauri::async_runtime::spawn_blocking(|| (system::encoders(), system::gstreamer())).await.map_err(|e| e.to_string())?;
    Ok(json!({
        "width": d.width,
        "height": d.height,
        "densityDpi": d.density_dpi,
        "sdk": 0,
        "hevc": enc.h265 && enc.mp4(),
        "model": system::os_name(),
        "session": system::session_name(),
        "encoders": if gst { enc.describe() } else { "GStreamer missing".into() },
    }))
}

#[tauri::command]
async fn prepare(app: AppHandle, engine: State<'_, Engine>, state: State<'_, SettingsState>) -> Res<Value> {
    let screen = desktop(&app);
    engine.prepare(&state.get(), screen).await
}

#[tauri::command]
async fn begin(app: AppHandle, engine: State<'_, Engine>, state: State<'_, SettingsState>) -> Res<Value> {
    let s = state.get();
    let v = engine.begin().await?;
    if s.video && s.hide_on_start {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.minimize();
        }
    }
    Ok(v)
}

#[tauri::command]
fn cancel(engine: State<'_, Engine>) -> Value {
    engine.cancel()
}

#[tauri::command]
fn restart(engine: State<'_, Engine>) -> Res<Value> {
    engine.restart()
}

#[tauri::command]
fn pause() -> Res<Value> {
    Err("Pause isn't available on Linux yet.".into())
}

#[tauri::command]
fn resume() -> Res<Value> {
    Err("Pause isn't available on Linux yet.".into())
}

/// Live levels aren't measured on Linux yet: -1 hides them.
#[tauri::command]
fn levels() -> Value {
    json!({ "mic": -1, "device": -1 })
}

#[tauri::command]
async fn stop(engine: State<'_, Engine>, files: State<'_, Files>) -> Res<library::Saved> {
    let s = engine.stop().await?;
    files.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    Ok(s)
}

#[tauri::command]
fn status(engine: State<'_, Engine>) -> Value {
    engine.status()
}

#[tauri::command]
async fn list_recordings(files: State<'_, Files>) -> Res<Value> {
    let items = tauri::async_runtime::spawn_blocking(library::list).await.map_err(|e| e.to_string())?;
    let mut map = files.0.lock().unwrap_or_else(|e| e.into_inner());
    map.clear();
    for i in &items {
        map.insert(i.id, i.path.clone());
    }
    Ok(json!({ "items": items }))
}

#[tauri::command]
async fn thumbnail(files: State<'_, Files>, id: i64) -> Res<Value> {
    let path = files.path(id)?;
    let url = tauri::async_runtime::spawn_blocking(move || library::thumbnail(&path)).await.map_err(|e| e.to_string())??;
    Ok(json!({ "url": url }))
}

#[tauri::command]
fn open_recording(files: State<'_, Files>, id: i64) -> Res<()> {
    system::open(&files.path(id)?.to_string_lossy())
}

/// Opens the folder that holds the file.
#[tauri::command]
fn share_recording(files: State<'_, Files>, ids: Vec<i64>) -> Res<()> {
    let first = *ids.first().ok_or("Nothing to show.")?;
    let path = files.path(first)?;
    let dir = path.parent().ok_or("No folder.")?;
    system::open(&dir.to_string_lossy())
}

#[tauri::command]
fn delete_recordings(files: State<'_, Files>, ids: Vec<i64>) -> Res<Value> {
    let mut deleted = 0;
    for id in ids {
        if let Ok(p) = files.path(id) {
            if std::fs::remove_file(&p).is_ok() {
                deleted += 1;
            }
        }
    }
    files.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    Ok(json!({ "deleted": deleted }))
}

#[tauri::command]
fn open_source() -> Res<()> {
    system::open(SOURCE)
}

/// Rekko steps aside, captures the screen and comes back. `area`: the
/// picture then waits in the app for its area to be chosen.
#[tauri::command]
async fn screenshot(app: AppHandle, engine: State<'_, Engine>, area: bool) -> Res<()> {
    engine.start_shot()?;
    let window = app.get_webview_window("main");
    if let Some(w) = &window {
        let _ = w.hide();
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    let img = engine::grab().await;
    if let Some(w) = &window {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
    engine.finish_shot(img, area)
}

#[tauri::command]
fn crop_preview(engine: State<'_, Engine>) -> Res<Value> {
    engine.crop_preview()
}

#[tauri::command]
fn crop_save(engine: State<'_, Engine>, files: State<'_, Files>, x: f64, y: f64, w: f64, h: f64) -> Res<library::Saved> {
    let c = |v: f64| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    let (x, y) = (c(x), c(y));
    let (w, h) = (c(w).min(1.0 - x), c(h).min(1.0 - y));
    if w <= 0.0 || h <= 0.0 {
        return Err("Choose a bigger area.".into());
    }
    let s = engine.crop_save(x, y, w, h)?;
    files.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    Ok(s)
}

#[tauri::command]
fn crop_discard(engine: State<'_, Engine>) {
    engine.crop_discard()
}

#[tauri::command]
async fn check_update(state: State<'_, UpdateState>) -> Res<Value> {
    let (tag, url) = tauri::async_runtime::spawn_blocking(|| update::check(system::package_kind())).await.map_err(|e| e.to_string())??;
    *state.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(url);
    Ok(update::answer(&tag))
}

#[tauri::command]
fn open_update(state: State<'_, UpdateState>) -> Res<()> {
    let url = state.0.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or("Check for updates first.")?;
    system::open(&url)
}

pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    tauri::Builder::default()
        .manage(Engine::default())
        .manage(Files::default())
        .manage(UpdateState::default())
        .setup(|app| {
            let settings = store::load(app.handle());
            app.manage(SettingsState::new(settings));
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window ends a take properly instead of losing it.
            if let tauri::WindowEvent::Destroyed = event {
                let engine = window.state::<Engine>();
                if engine.recording() {
                    let _ = tauri::async_runtime::block_on(engine.stop());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            set_settings,
            reset_settings,
            device_info,
            prepare,
            begin,
            cancel,
            restart,
            open_source,
            levels,
            pause,
            resume,
            stop,
            status,
            list_recordings,
            thumbnail,
            open_recording,
            share_recording,
            delete_recordings,
            screenshot,
            crop_preview,
            crop_save,
            crop_discard,
            check_update,
            open_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Rekko");
}
