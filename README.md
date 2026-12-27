# YTM

A lightweight, native YouTube Music desktop client for Fedora GNOME built with Rust, GTK4, Libadwaita, and WebKitGTK 6.0—paired with a native GNOME Shell top-bar extension for live playback control.

## Features

- **Native Fedora GNOME shell** — Built with Rust, GTK4, Libadwaita, and WebKitGTK 6.0 (no Electron).
- **Persistent sessions** — Stores cookies and login state locally in SQLite (`~/.local/share/ytm/webdata/cookies.sqlite`).
- **Dynamic theme blending** — Adapts the window chrome to match YouTube Music's live surface colour.
- **MPRIS2 integration** — Exposes `org.mpris.MediaPlayer2.io.github.pixelwalk.ytm` with live metadata, playback status, and `Seek` / `SetPosition` support.
- **Native GNOME Shell top-bar player** — Lightweight GNOME Shell 51 extension (`ytm-indicator@pixelwalk.github.io`) featuring:
  - Track title and artist header
  - Interactive accent-coloured seek slider with `mm:ss / mm:ss` time display
  - Horizontal transport controls (`Previous`, `Play/Pause`, `Next`)
  - Quick actions (`Open Full Player`, `Quit`)
  - Auto-hides cleanly when YTM is not running
- **Always-on background lifecycle** — Keeps playback running when the window is closed and exits cleanly via `--quit` or the top-bar menu.

## Requirements

- **OS:** Fedora Linux with GNOME Shell 51 (Wayland)
- **Build dependencies:** Rust (`cargo`), GTK4, Libadwaita, WebKitGTK 6.0 development headers

## Installation

### 1. Clone the repository

```bash
git clone https://github.com/Pixelwalk/YTM.git
cd YTM
```

### 2. Build and install locally

```bash
cargo build --release
install -Dm755 target/release/ytm ~/.local/bin/ytm
install -Dm644 data/io.github.pixelwalk.ytm.desktop ~/.local/share/applications/io.github.pixelwalk.ytm.desktop
install -Dm644 data/icons/hicolor/512x512/apps/io.github.pixelwalk.ytm.png ~/.local/share/icons/hicolor/512x512/apps/io.github.pixelwalk.ytm.png
gtk-update-icon-cache -f -t ~/.local/share/icons/hicolor 2>/dev/null || true
update-desktop-database ~/.local/share/applications 2>/dev/null || true
```

*(Ensure the `Exec=` line in `~/.local/share/applications/io.github.pixelwalk.ytm.desktop` points to `/home/<user>/.local/bin/ytm` if `~/.local/bin` is not in your GUI session `PATH`.)*

### 3. Install the GNOME Shell top-bar extension

```bash
./scripts/install-gnome-extension.sh
```

Log out and back in on Wayland so GNOME Shell loads the extension, then enable it:

```bash
gnome-extensions enable ytm-indicator@pixelwalk.github.io
```

## Usage

- Launch **YouTube Music** from the GNOME app launcher, or run `ytm` from a terminal.
- Start minimized in the background: `ytm --minimized`
- Quit cleanly: `ytm --quit` (or click **Quit** in the top-bar extension menu)

## License

This project is licensed under the [MIT License](LICENSE).
