use gtk4::glib;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tracing::{debug, trace};
use webkit6::prelude::*;
use webkit6::WebView;

pub const MEDIA_MESSAGE_HANDLER: &str = "ytmMedia";

/// Commands dispatched from native UI, tray (`ksni`), or MPRIS into the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerCommand {
    TogglePlayPause,
    NextTrack,
    PrevTrack,
    Seek(u64),
    ShowWindow,
    Quit,
}

/// Live playback state reported from YouTube Music via `ytmMedia`.
/// All fields default safely when idle (no mock tracks).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayerState {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub artwork_url: Option<String>,
    pub is_playing: bool,
    pub duration_ms: Option<u64>,
    pub position_ms: Option<u64>,
}

/// Broadcast-style single-latest-value state bus backed by `tokio::sync::watch`.
/// Phase 3 (`ksni` tray and `mpris-server`) can clone receivers via `subscribe()`.
#[derive(Clone)]
pub struct PlayerStateBus {
    tx: watch::Sender<PlayerState>,
}

impl PlayerStateBus {
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(PlayerState::default());
        Self { tx }
    }

    pub fn subscribe(&self) -> watch::Receiver<PlayerState> {
        self.tx.subscribe()
    }

    pub fn current(&self) -> PlayerState {
        self.tx.borrow().clone()
    }

    /// Publish a new state only when it differs from the previous value.
    /// Returns `true` if subscribers were notified.
    pub fn update(&self, next: PlayerState) -> bool {
        self.tx.send_if_modified(|current| {
            if *current == next {
                false
            } else {
                *current = next;
                true
            }
        })
    }
}

/// Safe Rust -> WebKitGTK transport controller.
/// Uses a `WeakRef<WebView>` so it never introduces a reference cycle.
#[derive(Clone)]
pub struct PlayerController {
    webview: glib::WeakRef<WebView>,
}

impl PlayerController {
    pub fn new(webview: &WebView) -> Self {
        let weak = glib::WeakRef::new();
        weak.set(Some(webview));
        Self { webview: weak }
    }

    pub fn execute(&self, cmd: PlayerCommand) {
        let owned_script;
        let script = match cmd {
            PlayerCommand::TogglePlayPause => JS_TOGGLE_PLAY_PAUSE,
            PlayerCommand::NextTrack => JS_NEXT_TRACK,
            PlayerCommand::PrevTrack => JS_PREV_TRACK,
            PlayerCommand::Seek(position_ms) => {
                let seconds = position_ms as f64 / 1000.0;
                owned_script = format!(
                    r#"(() => {{
  try {{
    const video = document.querySelector("video");
    if (video && Number.isFinite(video.duration) && video.duration > 0) {{
      video.currentTime = Math.max(0, Math.min(video.duration, {seconds:.3}));
    }}
  }} catch (_) {{}}
}})();"#,
                );
                owned_script.as_str()
            }
            PlayerCommand::ShowWindow | PlayerCommand::Quit => return,
        };

        let Some(webview) = self.webview.upgrade() else {
            trace!(?cmd, "Ignoring transport command; WebView no longer alive");
            return;
        };

        debug!(?cmd, "Evaluating transport command in WebView");
        webview.evaluate_javascript(
            script,
            None,
            None,
            None::<&gtk4::gio::Cancellable>,
            |_| {},
        );
    }
}

/// Injected user script that observes `navigator.mediaSession` and `<video>`
/// playback events, posting debounced `PlayerState` JSON to `ytmMedia`.
pub const MEDIA_BRIDGE_JS: &str = r##"
(() => {
  if (window.__ytmMediaBridgeInstalled) return;
  window.__ytmMediaBridgeInstalled = true;

  let lastPayload = "";
  let lastMetaKey = "";
  let lastPlaying = null;
  let lastPositionPushMs = 0;
  let lastPositionValueMs = null;
  let debounceTimer = null;
  let boundVideo = null;

  function toMs(seconds) {
    if (typeof seconds !== "number" || !Number.isFinite(seconds) || seconds < 0) {
      return null;
    }
    return Math.round(seconds * 1000);
  }

  function pickArtworkUrl(artwork) {
    if (!Array.isArray(artwork) || artwork.length === 0) return null;
    let bestUrl = null;
    let bestScore = -1;
    for (const item of artwork) {
      if (!item || typeof item.src !== "string" || item.src.length === 0) continue;
      let score = 0;
      if (typeof item.sizes === "string") {
        const m = item.sizes.match(/(\d+)\s*x\s*(\d+)/i);
        if (m) score = parseInt(m[1], 10) * parseInt(m[2], 10);
      }
      if (score >= bestScore) {
        bestScore = score;
        bestUrl = item.src;
      }
    }
    return bestUrl;
  }

  function getActiveVideo() {
    return document.querySelector("video");
  }

  function readState() {
    const ms = navigator.mediaSession || null;
    const meta = ms && ms.metadata ? ms.metadata : null;
    const video = getActiveVideo();

    const title = meta && typeof meta.title === "string" && meta.title.trim() ? meta.title.trim() : null;
    const artist = meta && typeof meta.artist === "string" && meta.artist.trim() ? meta.artist.trim() : null;
    const album = meta && typeof meta.album === "string" && meta.album.trim() ? meta.album.trim() : null;
    const artwork_url = meta ? pickArtworkUrl(meta.artwork) : null;

    let is_playing = false;
    if (ms && ms.playbackState === "playing") {
      is_playing = true;
    } else if (ms && ms.playbackState === "paused") {
      is_playing = false;
    } else if (video) {
      is_playing = !video.paused && !video.ended;
    }

    const duration_ms = video ? toMs(video.duration) : null;
    const position_ms = video ? toMs(video.currentTime) : null;

    return {
      title,
      artist,
      album,
      artwork_url,
      is_playing,
      duration_ms,
      position_ms,
    };
  }

  function postState(fromTimeUpdate = false) {
    const state = readState();
    const metaKey = JSON.stringify([
      state.title,
      state.artist,
      state.album,
      state.artwork_url,
      state.duration_ms,
    ]);
    const metaOrPlayChanged = metaKey !== lastMetaKey || state.is_playing !== lastPlaying;

    if (fromTimeUpdate && !metaOrPlayChanged) {
      const now = Date.now();
      const posChangedEnough =
        state.position_ms === null ||
        lastPositionValueMs === null ||
        Math.abs(state.position_ms - lastPositionValueMs) >= 1000;
      if (!posChangedEnough || now - lastPositionPushMs < 1000) {
        return;
      }
    }

    const payload = JSON.stringify(state);
    if (payload === lastPayload) return;

    lastPayload = payload;
    lastMetaKey = metaKey;
    lastPlaying = state.is_playing;
    lastPositionPushMs = Date.now();
    lastPositionValueMs = state.position_ms;

    const handler = window.webkit?.messageHandlers?.ytmMedia;
    if (handler && typeof handler.postMessage === "function") {
      handler.postMessage(payload);
    }
  }

  function scheduleReport(delay = 100) {
    if (debounceTimer !== null) clearTimeout(debounceTimer);
    debounceTimer = setTimeout(() => {
      debounceTimer = null;
      postState(false);
    }, delay);
  }

  function bindVideoEvents() {
    const video = getActiveVideo();
    if (!video || video === boundVideo) return;

    if (boundVideo) {
      boundVideo.removeEventListener("play", onLifecycleEvent);
      boundVideo.removeEventListener("pause", onLifecycleEvent);
      boundVideo.removeEventListener("loadedmetadata", onLifecycleEvent);
      boundVideo.removeEventListener("durationchange", onLifecycleEvent);
      boundVideo.removeEventListener("seeked", onLifecycleEvent);
      boundVideo.removeEventListener("timeupdate", onTimeUpdate);
    }

    boundVideo = video;
    video.addEventListener("play", onLifecycleEvent);
    video.addEventListener("pause", onLifecycleEvent);
    video.addEventListener("loadedmetadata", onLifecycleEvent);
    video.addEventListener("durationchange", onLifecycleEvent);
    video.addEventListener("seeked", onLifecycleEvent);
    video.addEventListener("timeupdate", onTimeUpdate);
    scheduleReport(50);
  }

  function onLifecycleEvent() {
    scheduleReport(80);
  }

  function onTimeUpdate() {
    postState(true);
  }

  // Observe MediaSession metadata/playbackState assignments when possible.
  try {
    const ms = navigator.mediaSession;
    if (ms) {
      const proto = Object.getPrototypeOf(ms);
      for (const prop of ["metadata", "playbackState"]) {
        const desc = Object.getOwnPropertyDescriptor(proto, prop);
        if (desc && desc.set && desc.get && desc.configurable) {
          Object.defineProperty(ms, prop, {
            configurable: true,
            enumerable: desc.enumerable,
            get() {
              return desc.get.call(this);
            },
            set(value) {
              const res = desc.set.call(this, value);
              scheduleReport(60);
              return res;
            },
          });
        }
      }
    }
  } catch (_) {
    // Some engines expose non-configurable MediaSession properties; fallback observers cover it.
  }

  window.__ytmReportMediaState = () => {
    bindVideoEvents();
    postState(false);
  };

  window.addEventListener("load", () => {
    bindVideoEvents();
    scheduleReport(100);
  });
  window.addEventListener("yt-navigate-finish", () => {
    bindVideoEvents();
    scheduleReport(150);
  });

  const observer = new MutationObserver(() => {
    if (!boundVideo || !boundVideo.isConnected) {
      bindVideoEvents();
    }
  });
  if (document.documentElement) {
    observer.observe(document.documentElement, {
      childList: true,
      subtree: true,
    });
  }

  // Safety-net poll for metadata changes when MediaSession setters aren't intercepted.
  setInterval(() => {
    bindVideoEvents();
    postState(false);
  }, 2000);

  bindVideoEvents();
  scheduleReport(100);
})();
"##;

const JS_TOGGLE_PLAY_PAUSE: &str = r##"
(() => {
  try {
    const selectors = [
      "ytmusic-player-bar #play-pause-button",
      "#play-pause-button",
      "tp-yt-paper-icon-button.play-pause-button",
    ];
    for (const sel of selectors) {
      const el = document.querySelector(sel);
      if (el && typeof el.click === "function") {
        el.click();
        return;
      }
    }
    const video = document.querySelector("video");
    if (video) {
      if (video.paused) {
        const p = video.play();
        if (p && typeof p.catch === "function") p.catch(() => {});
      } else {
        video.pause();
      }
    }
  } catch (_) {}
})();
"##;

const JS_NEXT_TRACK: &str = r##"
(() => {
  try {
    const selectors = [
      "ytmusic-player-bar .next-button",
      "tp-yt-paper-icon-button.next-button",
      '[aria-label="Next"]',
      '[aria-label="Next song"]',
    ];
    for (const sel of selectors) {
      const el = document.querySelector(sel);
      if (el && typeof el.click === "function") {
        el.click();
        return;
      }
    }
  } catch (_) {}
})();
"##;

const JS_PREV_TRACK: &str = r##"
(() => {
  try {
    const selectors = [
      "ytmusic-player-bar .previous-button",
      "tp-yt-paper-icon-button.previous-button",
      '[aria-label="Previous"]',
      '[aria-label="Previous song"]',
    ];
    for (const sel of selectors) {
      const el = document.querySelector(sel);
      if (el && typeof el.click === "function") {
        el.click();
        return;
      }
    }
  } catch (_) {}
})();
"##;
