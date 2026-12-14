# Rekko for Linux

A lightweight screen and sound recorder for Linux, built with Rust, Tauri 2, SolidJS and GStreamer. Same app as [Rekko for Windows](https://github.com/toscani-tenekeu/rekko) and [Rekko for Android](https://github.com/toscani-tenekeu/rekko-for-android).

## Install

Download the package for your system from [Releases](https://github.com/toscani-tenekeu/rekko-for-linux/releases/latest) (x86_64):

```sh
# Debian, Ubuntu, Linux Mint
sudo apt install ./Rekko_0.1.0_amd64.deb

# Fedora
sudo dnf install ./Rekko-0.1.0-1.x86_64.rpm
```

On Fedora, MP4 needs `gstreamer1-plugin-openh264` (or the RPM Fusion GStreamer plugins); otherwise Rekko records WebM.

## Features

- Screen with computer sound, microphone, or both; or sound only.
- X11 and Wayland (through the system's screen sharing dialog).
- Screenshots: whole screen or an area.
- Videos in `~/Videos/Rekko`, sound in `~/Music/Rekko`, screenshots in `~/Pictures/Rekko`.
- Checks for updates on GitHub.

## Build

```sh
npm ci
npx tauri build --bundles deb,rpm
```

Needs Rust, Node 22 and `libwebkit2gtk-4.1-dev`. Tests: `npm test` and `cargo test --workspace` in `src-tauri`.

## License

AGPL-3.0-or-later.
