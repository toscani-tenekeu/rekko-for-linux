//! The `gst-launch-1.0` pipeline for a recording plan. Rekko runs GStreamer as
//! a separate process and stops it with SIGINT (`-e` turns that into an
//! end-of-stream), so the file is always finished properly.

use crate::plan::Plan;

/// Where the picture comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// X11: the whole desktop.
    X11,
    /// Wayland: a PipeWire stream from the screen cast portal, on file descriptor 3.
    PipeWire { node: u32 },
}

/// The GStreamer elements installed on this computer that Rekko can use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Encoders {
    /// `x264enc` or `openh264enc`.
    pub h264: Option<String>,
    pub h265: bool,
    /// `avenc_aac`, `fdkaacenc` or `voaacenc`.
    pub aac: Option<String>,
    pub vp8: bool,
    pub opus: bool,
}

impl Encoders {
    /// The elements to look for, in order of preference.
    pub const PROBE: [&'static str; 10] = ["x264enc", "openh264enc", "h264parse", "x265enc", "h265parse", "avenc_aac", "fdkaacenc", "voaacenc", "vp8enc", "opusenc"];

    /// Builds the list from the elements that exist.
    pub fn from_available(has: impl Fn(&str) -> bool) -> Encoders {
        let first = |names: &[&str]| names.iter().find(|n| has(n)).map(|n| n.to_string());
        Encoders {
            // openh264 gives a raw stream that needs `h264parse` before MP4.
            h264: if has("x264enc") { Some("x264enc".into()) } else if has("openh264enc") && has("h264parse") { Some("openh264enc".into()) } else { None },
            h265: has("x265enc") && has("h265parse"),
            aac: first(&["avenc_aac", "fdkaacenc", "voaacenc"]),
            vp8: has("vp8enc"),
            opus: has("opusenc"),
        }
    }

    /// MP4 needs H.264 (or HEVC) and AAC; otherwise WebM with VP8 and Opus.
    pub fn mp4(&self) -> bool {
        self.h264.is_some() && self.aac.is_some()
    }

    /// A short description for Settings, like "H.264 + AAC (MP4)".
    pub fn describe(&self) -> String {
        if self.mp4() {
            "H.264 + AAC (MP4)".into()
        } else if self.vp8 && self.opus {
            "VP8 + Opus (WebM)".into()
        } else {
            "Missing".into()
        }
    }
}

/// The file extension a recording gets with these encoders.
pub fn extension(video: bool, enc: &Encoders) -> &'static str {
    match (video, enc.mp4()) {
        (true, true) => "mp4",
        (true, false) => "webm",
        (false, true) => "m4a",
        (false, false) => "ogg",
    }
}

/// Text for a property value in a pipeline description, quoted.
fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Sound inputs: the PulseAudio (or PipeWire) device names to record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inputs {
    /// None: the default microphone.
    pub mic: Option<String>,
    /// The monitor of the default output, like `alsa_output.pci.analog-stereo.monitor`.
    pub monitor: String,
}

/// The pipeline description for `gst-launch-1.0 -e`, writing to `path`.
/// Errors name what is missing.
pub fn describe(plan: &Plan, source: Source, enc: &Encoders, inputs: &Inputs, path: &str) -> Result<String, String> {
    let mp4 = enc.mp4();
    if plan.video && !mp4 && !(enc.vp8 && enc.opus) {
        return Err("GStreamer has no video encoder. Install gstreamer1.0-plugins-ugly and gstreamer1.0-libav (or the gstreamer1-plugins-ugly and gstreamer1-libav packages).".into());
    }
    if !plan.video && !mp4 && !enc.opus {
        return Err("GStreamer has no audio encoder. Install gstreamer1.0-libav (or gstreamer1-libav).".into());
    }
    let mut parts: Vec<String> = Vec::new();
    let mux = match (plan.video, mp4) {
        (_, true) => "mp4mux name=mux",
        (true, false) => "webmmux name=mux",
        (false, false) => "oggmux name=mux",
    };
    parts.push(format!("{mux} ! filesink location={}", quoted(path)));

    if plan.video {
        let src = match source {
            Source::X11 => "ximagesrc use-damage=false show-pointer=true".to_string(),
            Source::PipeWire { node } => format!("pipewiresrc fd=3 path={node} do-timestamp=true"),
        };
        let fps = plan.fps.max(1);
        let gop = fps * 2;
        let hevc = plan.mime == "video/hevc" && enc.h265 && mp4;
        let kbps = (plan.video_bitrate / 1000).max(500);
        let encoder = if hevc {
            format!("x265enc speed-preset=veryfast tune=zerolatency bitrate={kbps} key-int-max={gop} ! h265parse")
        } else if mp4 {
            match enc.h264.as_deref() {
                Some("openh264enc") => format!("openh264enc bitrate={} gop-size={gop} ! h264parse", plan.video_bitrate),
                _ => format!("x264enc speed-preset=veryfast tune=zerolatency bitrate={kbps} key-int-max={gop} ! video/x-h264,profile=high"),
            }
        } else {
            format!("vp8enc deadline=1 cpu-used=8 threads=4 target-bitrate={} keyframe-max-dist={gop}", plan.video_bitrate)
        };
        parts.push(format!(
            "{src} ! queue ! videorate ! video/x-raw,framerate={fps}/1 ! videoconvert ! videoscale ! video/x-raw,format=I420,width={},height={},pixel-aspect-ratio=1/1 ! queue ! {encoder} ! queue ! mux.",
            plan.width, plan.height
        ));
    }

    let audio_enc = if mp4 {
        match enc.aac.as_deref() {
            Some("fdkaacenc") => format!("fdkaacenc bitrate={}", plan.audio_bitrate),
            Some("voaacenc") => format!("voaacenc bitrate={}", plan.audio_bitrate),
            _ => format!("avenc_aac bitrate={}", plan.audio_bitrate),
        }
    } else {
        format!("opusenc bitrate={}", plan.audio_bitrate)
    };
    let raw = format!("audioconvert ! audioresample ! audio/x-raw,rate={},channels=2", plan.sample_rate);
    let mic_src = match &inputs.mic {
        Some(d) => format!("pulsesrc device={} do-timestamp=true", quoted(d)),
        None => "pulsesrc do-timestamp=true".to_string(),
    };
    let mon_src = format!("pulsesrc device={} do-timestamp=true", quoted(&inputs.monitor));
    match (plan.mic, plan.device_audio) {
        (true, true) => {
            parts.push(format!("audiomixer name=amix ! audioconvert ! {audio_enc} ! queue ! mux."));
            parts.push(format!("{mic_src} ! queue ! {raw} ! amix."));
            parts.push(format!("{mon_src} ! queue ! {raw} ! amix."));
        }
        (true, false) => parts.push(format!("{mic_src} ! queue ! {raw} ! {audio_enc} ! queue ! mux.")),
        (false, true) => parts.push(format!("{mon_src} ! queue ! {raw} ! {audio_enc} ! queue ! mux.")),
        (false, false) => {
            if !plan.video {
                return Err("Choose a sound to record.".into());
            }
        }
    }
    Ok(parts.join("  "))
}

/// Splits a pipeline description into `gst-launch-1.0` arguments: on spaces
/// outside double quotes. (gst-launch escapes spaces inside one argument, so a
/// whole description can't be passed as one.)
pub fn args(desc: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut prev = '\0';
    for c in desc.chars() {
        if c == '"' && prev != '\\' {
            quoted = !quoted;
        }
        if c == ' ' && !quoted {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
        prev = c;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn args_keep_quoted_paths_whole() {
        let a = args("filesrc location=\"/a b/c.mp4\"  ! fakesink");
        assert_eq!(a, vec!["filesrc", "location=\"/a b/c.mp4\"", "!", "fakesink"]);
    }

    use super::*;
    use crate::plan::{plan, Screen};
    use crate::settings::{AudioSource, Settings};

    const DESK: Screen = Screen { width: 1920, height: 1080, density_dpi: 96 };

    fn full() -> Encoders {
        Encoders::from_available(|_| true)
    }

    #[test]
    fn prefers_mp4_with_x264_and_avenc_aac() {
        let e = full();
        assert_eq!(e.h264.as_deref(), Some("x264enc"));
        assert_eq!(e.aac.as_deref(), Some("avenc_aac"));
        assert_eq!(extension(true, &e), "mp4");
        assert_eq!(extension(false, &e), "m4a");
    }

    #[test]
    fn falls_back_to_webm() {
        let e = Encoders::from_available(|n| n == "vp8enc" || n == "opusenc");
        assert!(!e.mp4());
        assert_eq!(extension(true, &e), "webm");
        let p = plan(&Settings::default(), DESK, false, "x");
        let d = describe(&p, Source::X11, &e, &Inputs::default(), "/tmp/a.webm").unwrap();
        assert!(d.contains("vp8enc") && d.contains("opusenc") && d.contains("webmmux"));
    }

    #[test]
    fn missing_encoders_are_named() {
        let p = plan(&Settings::default(), DESK, false, "x");
        let err = describe(&p, Source::X11, &Encoders::default(), &Inputs::default(), "/tmp/a").unwrap_err();
        assert!(err.contains("gstreamer1.0-plugins-ugly"));
    }

    #[test]
    fn both_sounds_go_through_a_mixer() {
        let s = Settings { audio: AudioSource::Both, ..Settings::default() };
        let p = plan(&s, DESK, false, "x");
        let i = Inputs { mic: None, monitor: "out.monitor".into() };
        let d = describe(&p, Source::PipeWire { node: 42 }, &full(), &i, "/home/a b/Rekko \"1\".mp4").unwrap();
        assert!(d.contains("audiomixer name=amix"));
        assert!(d.contains("pipewiresrc fd=3 path=42"));
        assert!(d.contains("device=\"out.monitor\""));
        assert!(d.contains("location=\"/home/a b/Rekko \\\"1\\\".mp4\""));
        assert!(d.contains("width=1920,height=1080"));
    }

    #[test]
    fn sound_only_has_no_video_branch() {
        let s = Settings { video: false, audio: AudioSource::Mic, ..Settings::default() };
        let d = describe(&plan(&s, DESK, false, "x"), Source::X11, &full(), &Inputs::default(), "/tmp/a.m4a").unwrap();
        assert!(!d.contains("ximagesrc"));
        assert!(d.contains("pulsesrc do-timestamp=true"));
    }
}

#[cfg(test)]
mod print {
    #[test]
    #[ignore]
    fn print_pipeline() {
        use crate::plan::{plan, Screen};
        use crate::settings::{AudioSource, Settings};
        let s = Settings { audio: AudioSource::Both, ..Settings::default() };
        let p = plan(&s, Screen { width: 1280, height: 720, density_dpi: 96 }, false, "x");
        let e = super::Encoders::from_available(|n| n != "openh264enc");
        let i = super::Inputs { mic: None, monitor: "m".into() };
        println!("PIPE {}", super::describe(&p, super::Source::X11, &e, &i, "/tmp/rk test.mp4").unwrap());
    }
}
