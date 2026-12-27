# Fedora Packaging Notes

Build the release binary and RPM with `cargo-generate-rpm`:

```bash
cargo build --release
cargo generate-rpm
```

## Runtime Dependencies & Codecs
- Core libraries: `gtk4`, `libadwaita`, `webkitgtk6.0`
- Optional tray helper (isolated GTK3 subprocess; falls back to `ksni` if absent):
  - `python3-gobject`, `libayatana-appindicator-gtk3`
- Audio/video playback codecs:
  - Fedora base: `gstreamer1-plugins-good`, `gstreamer1-plugins-bad-free`
  - Optional H.264/AAC/Opus decoding via RPM Fusion (`gstreamer1-plugin-libav`, `gstreamer1-plugins-ugly`) if any stream fails to decode.

## GNOME Tray / AppIndicator Caveat
- `ytm` exposes both MPRIS2 (`org.mpris.MediaPlayer2.io.github.pixelwalk.ytm`) and StatusNotifierItem (`ksni`).
- On stock GNOME, native media controls appear automatically via MPRIS2.
- System tray icons require a working `StatusNotifierWatcher` (e.g., an up-to-date AppIndicator extension on GNOME, or native support on KDE/Waybar). If the extension returns a D-Bus error, `ytm` logs a warning and continues running normally with MPRIS2 active.
