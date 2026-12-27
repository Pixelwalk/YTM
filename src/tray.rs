use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ksni::menu::StandardItem;
use ksni::{Category, MenuItem, Status, ToolTip, Tray, TrayMethods};
use serde::Serialize;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

use crate::app::{APP_ID, APP_TITLE};
use crate::media::{PlayerCommand, PlayerState};

const TRAY_ICON_NAME: &str = "audio-x-generic-symbolic";
const MAX_REGISTER_ATTEMPTS: usize = 3;
const RETRY_DELAY: Duration = Duration::from_secs(2);
const PROGRESS_THROTTLE: Duration = Duration::from_secs(3);
const PROGRESS_BAR_WIDTH: usize = 20;

fn format_mm_ss(ms: u64) -> String {
    let total_seconds = ms / 1000;
    let minutes = total_seconds / 60;
    let seconds = total_seconds % 60;
    format!("{minutes:02}:{seconds:02}")
}

fn format_progress_label(state: &PlayerState) -> String {
    match state.duration_ms {
        Some(duration_ms) if duration_ms > 0 => {
            let pos_ms = state.position_ms.unwrap_or(0).min(duration_ms);
            let filled = ((pos_ms as f64 / duration_ms as f64) * PROGRESS_BAR_WIDTH as f64)
                .round()
                .clamp(0.0, PROGRESS_BAR_WIDTH as f64) as usize;
            let bar: String = "█"
                .repeat(filled)
                .chars()
                .chain("░".repeat(PROGRESS_BAR_WIDTH - filled).chars())
                .collect();
            format!(
                "{} / {}  {bar}",
                format_mm_ss(pos_ms),
                format_mm_ss(duration_ms)
            )
        }
        _ => format!("00:00 / 00:00  {}", "░".repeat(PROGRESS_BAR_WIDTH)),
    }
}

fn metadata_changed(a: &PlayerState, b: &PlayerState) -> bool {
    a.title != b.title
        || a.artist != b.artist
        || a.is_playing != b.is_playing
        || a.duration_ms != b.duration_ms
}

/// Isolated GTK3 + AyatanaAppIndicator3 (with AppIndicator3 fallback) helper
/// embedded directly so single-binary packages need no extra runtime file lookup.
const APPINDICATOR_HELPER_PY: &str = r#"
import json
import sys
import threading

import gi

gi.require_version("Gtk", "3.0")
try:
    gi.require_version("AyatanaAppIndicator3", "0.1")
    from gi.repository import AyatanaAppIndicator3 as AppIndicator
except (ValueError, ImportError):
    gi.require_version("AppIndicator3", "0.1")
    from gi.repository import AppIndicator3 as AppIndicator

from gi.repository import GLib, Gtk

APP_TITLE = "YouTube Music"
BAR_WIDTH = 20


def emit(event):
    try:
        sys.stdout.write(json.dumps({"event": event}) + "\n")
        sys.stdout.flush()
    except OSError:
        pass


def format_header(title, artist):
    if title and artist:
        return f"{title} — {artist}"
    if title:
        return title
    return APP_TITLE


def format_mm_ss(ms):
    total_s = max(0, int(ms) // 1000)
    return f"{total_s // 60:02d}:{total_s % 60:02d}"


def format_progress(position_ms, duration_ms):
    if duration_ms is None or duration_ms <= 0:
        return "00:00 / 00:00  " + ("░" * BAR_WIDTH)
    pos = max(0, min(int(position_ms or 0), int(duration_ms)))
    filled = int(round((pos / float(duration_ms)) * BAR_WIDTH))
    filled = max(0, min(BAR_WIDTH, filled))
    bar = ("█" * filled) + ("░" * (BAR_WIDTH - filled))
    return f"{format_mm_ss(pos)} / {format_mm_ss(duration_ms)}  {bar}"


class TrayHelper:
    def __init__(self):
        self.indicator = AppIndicator.Indicator.new(
            "io.github.pixelwalk.ytm",
            "audio-x-generic-symbolic",
            AppIndicator.IndicatorCategory.APPLICATION_STATUS,
        )
        self.indicator.set_status(AppIndicator.IndicatorStatus.ACTIVE)
        self.indicator.set_title(APP_TITLE)

        self.menu = Gtk.Menu()

        self.header_item = Gtk.MenuItem(label=APP_TITLE)
        self.header_item.set_sensitive(False)
        self.menu.append(self.header_item)

        self.progress_item = Gtk.MenuItem(label=format_progress(None, None))
        self.progress_item.set_sensitive(False)
        self.menu.append(self.progress_item)
        self.menu.append(Gtk.SeparatorMenuItem())

        self.play_pause_item = Gtk.MenuItem(label="Play")
        self.play_pause_item.connect("activate", lambda _i: emit("toggle_play_pause"))
        self.menu.append(self.play_pause_item)

        prev_item = Gtk.MenuItem(label="Previous")
        prev_item.connect("activate", lambda _i: emit("prev"))
        self.menu.append(prev_item)

        next_item = Gtk.MenuItem(label="Next")
        next_item.connect("activate", lambda _i: emit("next"))
        self.menu.append(next_item)

        self.menu.append(Gtk.SeparatorMenuItem())

        show_item = Gtk.MenuItem(label="Open Full Player")
        show_item.connect("activate", lambda _i: emit("show"))
        self.menu.append(show_item)

        quit_item = Gtk.MenuItem(label="Quit")
        quit_item.connect("activate", self._on_quit)
        self.menu.append(quit_item)

        self.menu.show_all()
        self.indicator.set_menu(self.menu)

    def _on_quit(self, _item):
        emit("quit")
        Gtk.main_quit()

    def apply_state(self, data):
        title = data.get("title") or ""
        artist = data.get("artist") or ""
        is_playing = bool(data.get("is_playing", False))
        position_ms = data.get("position_ms")
        duration_ms = data.get("duration_ms")

        header = format_header(title, artist)
        self.header_item.set_label(header)
        self.indicator.set_title(header)
        self.progress_item.set_label(format_progress(position_ms, duration_ms))
        self.play_pause_item.set_label("Pause" if is_playing else "Play")
        return False


def stdin_reader(helper):
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        cmd = msg.get("cmd")
        if cmd == "quit":
            GLib.idle_add(Gtk.main_quit)
            return
        if cmd == "state":
            GLib.idle_add(helper.apply_state, msg)
    # Parent exited (EOF on stdin): terminate cleanly.
    GLib.idle_add(Gtk.main_quit)


def main():
    helper = TrayHelper()
    reader = threading.Thread(target=stdin_reader, args=(helper,), daemon=True)
    reader.start()
    emit("ready")
    Gtk.main()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
"#;

#[derive(Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum HelperCommand<'a> {
    State {
        title: Option<&'a str>,
        artist: Option<&'a str>,
        is_playing: bool,
        position_ms: Option<u64>,
        duration_ms: Option<u64>,
    },
    Quit,
}

fn send_helper_cmd(stdin: &mut impl Write, cmd: &HelperCommand<'_>) -> std::io::Result<()> {
    let line = serde_json::to_string(cmd)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    stdin.write_all(line.as_bytes())?;
    stdin.write_all(b"\n")?;
    stdin.flush()
}

fn write_state(stdin: &mut impl Write, state: &PlayerState) -> std::io::Result<()> {
    send_helper_cmd(
        stdin,
        &HelperCommand::State {
            title: state.title.as_deref(),
            artist: state.artist.as_deref(),
            is_playing: state.is_playing,
            position_ms: state.position_ms,
            duration_ms: state.duration_ms,
        },
    )
}

fn stop_child(mut child: Child, stdin: Option<std::process::ChildStdin>) {
    if let Some(mut pipe) = stdin {
        let _ = send_helper_cmd(&mut pipe, &HelperCommand::Quit);
        drop(pipe);
    }

    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            Err(_) => return,
        }
    }
}

/// Attempt to run the isolated `AyatanaAppIndicator3` subprocess helper.
/// Returns `true` if the helper initialized and ran normally (or shut down on request),
/// or `false` if unavailable so the caller can fall back to `ksni`.
async fn try_run_appindicator(
    state_rx: &mut watch::Receiver<PlayerState>,
    cmd_tx: &mpsc::UnboundedSender<PlayerCommand>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> bool {
    let mut child = match Command::new("python3")
        .args(["-u", "-c", APPINDICATOR_HELPER_PY])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            debug!(error = %err, "python3 unavailable for AppIndicator helper; falling back to ksni");
            return false;
        }
    };

    let mut stdin = match child.stdin.take() {
        Some(stdin) => stdin,
        None => {
            stop_child(child, None);
            return false;
        }
    };
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            stop_child(child, Some(stdin));
            return false;
        }
    };

    let (evt_tx, mut evt_rx) = mpsc::unbounded_channel::<String>();
    std::thread::Builder::new()
        .name("ytm-tray-stdout".to_string())
        .spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(text) => {
                        if evt_tx.send(text).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        })
        .ok();

    let ready = match tokio::select! {
        line = evt_rx.recv() => line,
        _ = shutdown_rx.changed() => {
            stop_child(child, Some(stdin));
            return true;
        }
    } {
        Some(line) => serde_json::from_str::<serde_json::Value>(&line)
            .ok()
            .and_then(|v| v.get("event").and_then(|e| e.as_str()).map(str::to_owned))
            .as_deref()
            == Some("ready"),
        None => false,
    };

    if !ready {
        debug!("AppIndicator helper exited before ready; falling back to ksni");
        stop_child(child, Some(stdin));
        return false;
    }

    info!(pid = child.id(), "Started isolated AyatanaAppIndicator3 tray helper");

    let mut last_sent = state_rx.borrow().clone();
    let mut last_progress_push = Instant::now();
    let _ = write_state(&mut stdin, &last_sent);

    loop {
        tokio::select! {
            changed = state_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let next = state_rx.borrow().clone();
                let urgent = metadata_changed(&last_sent, &next);
                if !urgent && last_progress_push.elapsed() < PROGRESS_THROTTLE {
                    continue;
                }
                if let Err(err) = write_state(&mut stdin, &next) {
                    warn!(error = %err, "Failed to write state to AppIndicator helper");
                    break;
                }
                last_sent = next;
                last_progress_push = Instant::now();
            }
            maybe_line = evt_rx.recv() => {
                let Some(line) = maybe_line else {
                    if !*shutdown_rx.borrow() {
                        warn!("AppIndicator tray helper exited unexpectedly; MPRIS2 remains active");
                    }
                    break;
                };
                let event = serde_json::from_str::<serde_json::Value>(&line)
                    .ok()
                    .and_then(|v| v.get("event").and_then(|e| e.as_str()).map(str::to_owned));
                match event.as_deref() {
                    Some("toggle_play_pause") => { let _ = cmd_tx.send(PlayerCommand::TogglePlayPause); }
                    Some("prev") => { let _ = cmd_tx.send(PlayerCommand::PrevTrack); }
                    Some("next") => { let _ = cmd_tx.send(PlayerCommand::NextTrack); }
                    Some("show") => { let _ = cmd_tx.send(PlayerCommand::ShowWindow); }
                    Some("quit") => {
                        let _ = cmd_tx.send(PlayerCommand::Quit);
                        break;
                    }
                    _ => {}
                }
            }
            shutdown = shutdown_rx.changed() => {
                if shutdown.is_err() || *shutdown_rx.borrow() {
                    debug!("Shutting down AppIndicator tray helper");
                    break;
                }
            }
        }
    }

    stop_child(child, Some(stdin));
    info!("AppIndicator tray helper stopped");
    true
}

struct YtmTray {
    state: PlayerState,
    cmd_tx: mpsc::UnboundedSender<PlayerCommand>,
}

impl YtmTray {
    fn status_label(&self) -> String {
        match (&self.state.title, &self.state.artist) {
            (Some(title), Some(artist)) if !artist.is_empty() => format!("{title} — {artist}"),
            (Some(title), _) => title.clone(),
            _ => APP_TITLE.to_string(),
        }
    }

    fn send(&self, cmd: PlayerCommand) {
        if self.cmd_tx.send(cmd).is_err() {
            debug!(?cmd, "Command channel closed; ignoring tray action");
        }
    }
}

impl Tray for YtmTray {
    fn id(&self) -> String {
        APP_ID.to_string()
    }

    fn category(&self) -> Category {
        Category::ApplicationStatus
    }

    fn status(&self) -> Status {
        Status::Active
    }

    fn icon_name(&self) -> String {
        TRAY_ICON_NAME.to_string()
    }

    fn title(&self) -> String {
        APP_TITLE.to_string()
    }

    fn tool_tip(&self) -> ToolTip {
        let description = self.status_label();
        ToolTip {
            icon_name: TRAY_ICON_NAME.to_string(),
            title: APP_TITLE.to_string(),
            description,
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(PlayerCommand::ShowWindow);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let play_pause_label = if self.state.is_playing {
            "Pause"
        } else {
            "Play"
        };

        vec![
            StandardItem {
                label: self.status_label(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: format_progress_label(&self.state),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: play_pause_label.to_string(),
                activate: Box::new(|tray: &mut Self| tray.send(PlayerCommand::TogglePlayPause)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Previous".to_string(),
                activate: Box::new(|tray: &mut Self| tray.send(PlayerCommand::PrevTrack)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Next".to_string(),
                activate: Box::new(|tray: &mut Self| tray.send(PlayerCommand::NextTrack)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Open Full Player".to_string(),
                activate: Box::new(|tray: &mut Self| tray.send(PlayerCommand::ShowWindow)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Quit".to_string(),
                activate: Box::new(|tray: &mut Self| tray.send(PlayerCommand::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

fn is_watcher_unavailable(err_msg: &str) -> bool {
    err_msg.contains("ServiceUnknown")
        || err_msg.contains("NameHasNoOwner")
        || err_msg.contains("NoReply")
        || err_msg.contains("not provided by any .service files")
}

async fn run_ksni(
    mut state_rx: watch::Receiver<PlayerState>,
    cmd_tx: mpsc::UnboundedSender<PlayerCommand>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut handle = None;

    for attempt in 1..=MAX_REGISTER_ATTEMPTS {
        if *shutdown_rx.borrow() {
            return;
        }

        let tray = YtmTray {
            state: state_rx.borrow().clone(),
            cmd_tx: cmd_tx.clone(),
        };

        match tray.spawn().await {
            Ok(h) => {
                info!(icon = TRAY_ICON_NAME, attempt, "Registered StatusNotifierItem tray (ksni)");
                handle = Some(h);
                break;
            }
            Err(err) => {
                let err_msg = err.to_string();

                if err_msg.contains("Invalid element in string array") {
                    warn!(
                        error = %err,
                        "StatusNotifierWatcher rejected ksni registration while emitting \
                         RegisteredStatusNotifierItems (known GNOME AppIndicator bug). \
                         Not retrying; MPRIS2 controls and window access remain active."
                    );
                    return;
                }

                if is_watcher_unavailable(&err_msg) && attempt < MAX_REGISTER_ATTEMPTS {
                    debug!(
                        attempt,
                        max_attempts = MAX_REGISTER_ATTEMPTS,
                        delay_s = RETRY_DELAY.as_secs(),
                        error = %err,
                        "StatusNotifierWatcher not ready yet; retrying registration"
                    );
                    tokio::select! {
                        _ = tokio::time::sleep(RETRY_DELAY) => continue,
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                return;
                            }
                        }
                    }
                    continue;
                }

                debug!(
                    attempt,
                    error = %err,
                    "StatusNotifierItem spawn failed; retrying once without owning bus name"
                );
                let fallback_tray = YtmTray {
                    state: state_rx.borrow().clone(),
                    cmd_tx: cmd_tx.clone(),
                };
                match fallback_tray.disable_dbus_name(true).spawn().await {
                    Ok(h) => {
                        info!(
                            icon = TRAY_ICON_NAME,
                            "Registered StatusNotifierItem tray (ksni unique-name fallback)"
                        );
                        handle = Some(h);
                        break;
                    }
                    Err(fallback_err) => {
                        warn!(
                            error = %fallback_err,
                            "Failed to register StatusNotifierItem tray; continuing with MPRIS2 only"
                        );
                        return;
                    }
                }
            }
        }
    }

    let Some(handle) = handle else {
        return;
    };

    let mut last_sent = state_rx.borrow().clone();
    let mut last_progress_push = Instant::now();

    loop {
        tokio::select! {
            changed = state_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let next_state = state_rx.borrow().clone();
                let urgent = metadata_changed(&last_sent, &next_state);
                if !urgent && last_progress_push.elapsed() < PROGRESS_THROTTLE {
                    continue;
                }
                last_sent = next_state.clone();
                last_progress_push = Instant::now();
                handle.update(move |tray| {
                    tray.state = next_state;
                }).await;
            }
            shutdown = shutdown_rx.changed() => {
                if shutdown.is_err() || *shutdown_rx.borrow() {
                    debug!("Shutting down StatusNotifierItem tray");
                    break;
                }
            }
        }
    }

    handle.shutdown().await;
    info!("StatusNotifierItem tray stopped");
}

/// Start the system tray: prefers the isolated `AyatanaAppIndicator3` subprocess
/// helper (mirrors NX so GTK3 and GTK4 stay isolated) and falls back to `ksni`.
pub async fn run(
    mut state_rx: watch::Receiver<PlayerState>,
    cmd_tx: mpsc::UnboundedSender<PlayerCommand>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    if try_run_appindicator(&mut state_rx, &cmd_tx, &mut shutdown_rx).await {
        return;
    }

    run_ksni(state_rx, cmd_tx, shutdown_rx).await;
}
