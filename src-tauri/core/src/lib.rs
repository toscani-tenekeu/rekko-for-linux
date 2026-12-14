//! Platform independent parts of Rekko for Linux: the settings, the rules that
//! turn them into a recording plan, the GStreamer pipeline for that plan, and
//! reading an MP4's length. Kept free of Tauri so `cargo test` runs anywhere.

pub mod mp4;
pub mod pipeline;
pub mod plan;
pub mod settings;

pub use pipeline::{Encoders, Source};
pub use plan::{file_name, plan, Plan, Screen};
pub use settings::{AudioSource, Codec, Resolution, Settings};
