use std::fs;
use std::path::PathBuf;

use gtk4::{gdk, glib};
use serde::Deserialize;
use tracing::{debug, info, trace, warn};
use webkit6::prelude::*;
use webkit6::{
    CookieAcceptPolicy, CookiePersistentStorage, LoadEvent, NetworkSession,
    UserContentInjectedFrames, UserContentManager, UserScript, UserScriptInjectionTime,
    UserStyleLevel, UserStyleSheet, WebView,
};

use crate::media::{self, PlayerState, MEDIA_MESSAGE_HANDLER};

pub const YTM_URL: &str = "https://music.youtube.com";
const THEME_MESSAGE_HANDLER: &str = "ytmTheme";

/// Minimal, non-destructive user stylesheet for a calmer native desktop feel.
/// Disable at runtime by setting `YTM_DISABLE_USER_CSS=1`.
const ADAPTIVE_USER_CSS: &str = r#"
html, body {
  overscroll-behavior-y: none;
  scrollbar-width: thin;
}

ytmusic-nav-bar,
ytmusic-player-bar {
  user-select: none;
  -webkit-user-select: none;
}
"#;

/// Computed surface RGB colour reported live by the YouTube Music page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct SurfaceColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl SurfaceColor {
    /// Relative luminance per WCAG 2.x (sRGB -> linear -> Y).
    pub fn relative_luminance(self) -> f64 {
        fn linearize(channel: u8) -> f64 {
            let c = f64::from(channel) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linearize(self.r) + 0.7152 * linearize(self.g) + 0.0722 * linearize(self.b)
    }

    pub fn is_dark(self) -> bool {
        self.relative_luminance() < 0.45
    }

    /// Readable foreground colour derived from surface luminance.
    pub fn contrast_fg_css(self) -> &'static str {
        if self.is_dark() {
            "rgba(255, 255, 255, 0.92)"
        } else {
            "rgba(0, 0, 0, 0.87)"
        }
    }

    pub fn to_css_rgb(self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }
}

/// Lightweight script that samples YouTube Music's live computed top-bar /
/// theme surface colour and posts `{r, g, b}` JSON to the native handler
/// only when the value actually changes.
const THEME_SAMPLER_JS: &str = r##"
(() => {
  if (window.__ytmThemeSamplerInstalled) return;
  window.__ytmThemeSamplerInstalled = true;

  let lastSent = "";
  let timer = null;
  let rafPending = false;

  const canvas = document.createElement("canvas");
  canvas.width = 1;
  canvas.height = 1;
  const ctx = canvas.getContext("2d", { willReadFrequently: true });

  function parseOpaqueColor(raw) {
    if (!raw || raw === "transparent" || raw === "none") return null;
    const trimmed = raw.trim();
    const m = trimmed.match(/^rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)(?:[,/\s]+([\d.]+))?\s*\)$/i);
    if (m) {
      const a = m[4] === undefined ? 1 : parseFloat(m[4]);
      if (isNaN(a) || a < 0.9) return null;
      return {
        r: Math.max(0, Math.min(255, Math.round(parseFloat(m[1])))),
        g: Math.max(0, Math.min(255, Math.round(parseFloat(m[2])))),
        b: Math.max(0, Math.min(255, Math.round(parseFloat(m[3])))),
      };
    }
    if (ctx) {
      ctx.clearRect(0, 0, 1, 1);
      ctx.fillStyle = "rgba(0,0,0,0)";
      ctx.fillStyle = trimmed;
      ctx.fillRect(0, 0, 1, 1);
      const data = ctx.getImageData(0, 0, 1, 1).data;
      if (data[3] >= 230) {
        return { r: data[0], g: data[1], b: data[2] };
      }
    }
    return null;
  }

  function sampleColor() {
    const selectors = [
      "ytmusic-nav-bar",
      "#nav-bar-background",
      "ytmusic-app-layout",
    ];
    for (const sel of selectors) {
      const el = document.querySelector(sel);
      if (!el) continue;
      const bg = getComputedStyle(el).backgroundColor;
      const parsed = parseOpaqueColor(bg);
      if (parsed) return parsed;
    }

    const meta = document.querySelector('meta[name="theme-color"]');
    if (meta && meta.content) {
      const parsed = parseOpaqueColor(meta.content);
      if (parsed) return parsed;
    }

    for (const el of [document.body, document.documentElement]) {
      if (!el) continue;
      const bg = getComputedStyle(el).backgroundColor;
      const parsed = parseOpaqueColor(bg);
      if (parsed) return parsed;
    }

    return null;
  }

  function postSample() {
    const color = sampleColor();
    if (!color) return;
    const key = `${color.r},${color.g},${color.b}`;
    if (key === lastSent) return;
    lastSent = key;
    const handler = window.webkit?.messageHandlers?.ytmTheme;
    if (handler && typeof handler.postMessage === "function") {
      handler.postMessage(JSON.stringify(color));
    }
  }

  function scheduleSample(delay = 120) {
    if (timer !== null) clearTimeout(timer);
    timer = setTimeout(() => {
      timer = null;
      postSample();
    }, delay);
  }

  window.__ytmSampleTheme = postSample;

  window.addEventListener("load", () => scheduleSample(50));
  window.addEventListener("yt-navigate-finish", () => scheduleSample(150));
  window.addEventListener("scroll", () => {
    if (rafPending) return;
    rafPending = true;
    requestAnimationFrame(() => {
      rafPending = false;
      postSample();
    });
  }, { passive: true, capture: true });

  const observer = new MutationObserver(() => scheduleSample(150));
  if (document.documentElement) {
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["style", "class", "dark"],
    });
  }

  const head = document.head;
  if (head) {
    observer.observe(head, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["content"],
    });
  }

  setInterval(postSample, 2000);
  requestAnimationFrame(postSample);
})();
"##;

#[derive(Debug, Clone)]
pub struct WebDataPaths {
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl WebDataPaths {
    pub fn resolve() -> Self {
        Self {
            data_dir: glib::user_data_dir().join("ytm").join("webdata"),
            cache_dir: glib::user_cache_dir().join("ytm").join("webdata"),
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.data_dir)?;
        fs::create_dir_all(&self.cache_dir)?;
        Ok(())
    }
}

/// Create a `WebView` backed by a persistent `NetworkSession` so cookies,
/// logins, and local storage survive across restarts.
///
/// Calls `on_theme_change` whenever the page reports a new opaque surface colour,
/// and `on_media_state` whenever playback metadata/state changes.
pub fn build_webview<F, M>(on_theme_change: F, on_media_state: M) -> WebView
where
    F: Fn(SurfaceColor) + 'static,
    M: Fn(PlayerState) + 'static,
{
    let paths = WebDataPaths::resolve();
    if let Err(err) = paths.ensure_dirs() {
        tracing::error!(
            error = %err,
            data_dir = %paths.data_dir.display(),
            cache_dir = %paths.cache_dir.display(),
            "Failed to create WebKit data/cache directories"
        );
    }

    let data_dir_str = paths.data_dir.to_string_lossy();
    let cache_dir_str = paths.cache_dir.to_string_lossy();
    debug!(
        data_dir = %data_dir_str,
        cache_dir = %cache_dir_str,
        "Creating persistent WebKit NetworkSession"
    );

    let ucm = UserContentManager::new();
    let disable_user_css = std::env::var("YTM_DISABLE_USER_CSS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if !disable_user_css {
        let user_style = UserStyleSheet::new(
            ADAPTIVE_USER_CSS,
            UserContentInjectedFrames::TopFrame,
            UserStyleLevel::User,
            &[],
            &[],
        );
        ucm.add_style_sheet(&user_style);
        debug!("Enabled adaptive WebKit user stylesheet");
    } else {
        debug!("Adaptive WebKit user stylesheet disabled via YTM_DISABLE_USER_CSS");
    }

    let theme_script = UserScript::new(
        THEME_SAMPLER_JS,
        UserContentInjectedFrames::TopFrame,
        UserScriptInjectionTime::End,
        &[],
        &[],
    );
    ucm.add_script(&theme_script);

    let media_script = UserScript::new(
        media::MEDIA_BRIDGE_JS,
        UserContentInjectedFrames::TopFrame,
        UserScriptInjectionTime::End,
        &[],
        &[],
    );
    ucm.add_script(&media_script);

    ucm.connect_script_message_received(Some(THEME_MESSAGE_HANDLER), move |_ucm, value| {
        let raw = value.to_str();
        match serde_json::from_str::<SurfaceColor>(&raw) {
            Ok(color) => {
                trace!(r = color.r, g = color.g, b = color.b, "Sampled page surface colour");
                on_theme_change(color);
            }
            Err(err) => {
                warn!(error = %err, payload = %raw, "Ignoring invalid theme sample payload");
            }
        }
    });

    if !ucm.register_script_message_handler(THEME_MESSAGE_HANDLER, None) {
        warn!(
            handler = THEME_MESSAGE_HANDLER,
            "Failed to register WebKit script message handler"
        );
    }

    ucm.connect_script_message_received(Some(MEDIA_MESSAGE_HANDLER), move |_ucm, value| {
        let raw = value.to_str();
        match serde_json::from_str::<PlayerState>(&raw) {
            Ok(state) => {
                trace!(
                    title = ?state.title,
                    artist = ?state.artist,
                    is_playing = state.is_playing,
                    position_ms = ?state.position_ms,
                    duration_ms = ?state.duration_ms,
                    "Received media state update"
                );
                on_media_state(state);
            }
            Err(err) => {
                warn!(error = %err, payload = %raw, "Ignoring invalid media state payload");
            }
        }
    });

    if !ucm.register_script_message_handler(MEDIA_MESSAGE_HANDLER, None) {
        warn!(
            handler = MEDIA_MESSAGE_HANDLER,
            "Failed to register WebKit media message handler"
        );
    }

    let session = NetworkSession::new(Some(&data_dir_str), Some(&cache_dir_str));
    let cookies_path = paths.data_dir.join("cookies.sqlite");
    let cookies_path_str = cookies_path.to_string_lossy();

    if let Some(cookie_manager) = session.cookie_manager() {
        cookie_manager.set_persistent_storage(&cookies_path_str, CookiePersistentStorage::Sqlite);
        cookie_manager.set_accept_policy(CookieAcceptPolicy::Always);
    } else {
        warn!("NetworkSession has no CookieManager; cookies will not persist");
    }

    info!(
        data_dir = %data_dir_str,
        cache_dir = %cache_dir_str,
        cookies_path = %cookies_path_str,
        ephemeral = session.is_ephemeral(),
        "Configured persistent WebKit NetworkSession"
    );

    let webview = WebView::builder()
        .network_session(&session)
        .user_content_manager(&ucm)
        .build();
    webview.set_hexpand(true);
    webview.set_vexpand(true);

    // Keep the WebView transparent until page paint completes so there is no light flash.
    webview.set_background_color(&gdk::RGBA::TRANSPARENT);

    webview.connect_load_changed(|wv, event| {
        if event == LoadEvent::Finished {
            debug!("Page load finished; requesting theme and media state samples");
            wv.evaluate_javascript(
                "window.__ytmSampleTheme && window.__ytmSampleTheme(); window.__ytmReportMediaState && window.__ytmReportMediaState();",
                None,
                None,
                None::<&gtk4::gio::Cancellable>,
                |_| {},
            );
        }
    });

    info!(url = YTM_URL, "Loading YouTube Music");
    webview.load_uri(YTM_URL);

    webview
}
