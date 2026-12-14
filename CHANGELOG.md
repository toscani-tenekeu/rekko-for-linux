# Changelog

## [0.1.0] - 2026-12-14

First release of Rekko for Linux (x86_64), as a .deb (Debian, Ubuntu, Mint) and an .rpm (Fedora).

### Added
- Screen recording with sound: computer sound, microphone, or both, in MP4 (H.264 + AAC). Without those encoders Rekko records WebM (VP8 + Opus).
- Sound only: an .m4a in ~/Music/Rekko, like on Windows and Android.
- Works on X11 and on Wayland (GNOME, KDE and others, through the system's screen sharing dialog).
- Screenshots of the whole screen or of an area you choose, saved in ~/Pictures/Rekko.
- Countdown, Start over, size and frame rate, HEVC when GStreamer has x265.
- Recordings list with previews: open, show in folder, delete.
- Update check: Rekko offers the newer .deb or .rpm when one is out.

### Known limits
- No pause yet, and no live sound levels.
- Recording needs GStreamer (installed with the package).
