use std::cell::RefCell;
use std::rc::Rc;

use gtk4::gdk;
use gtk4::gio::{self, ApplicationFlags};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info};
use webkit6::WebView;

use crate::cli;
use crate::media::{PlayerCommand, PlayerController, PlayerState, PlayerStateBus};
use crate::mpris;
use crate::webview::{self, SurfaceColor};

pub const APP_ID: &str = "io.github.pixelwalk.ytm";
pub const APP_TITLE: &str = "YouTube Music";
const DEFAULT_WIDTH: i32 = 1280;
const DEFAULT_HEIGHT: i32 = 800;

/// Structural CSS rules only (no hardcoded theme colours).
const BASE_SHELL_CSS: &str = r#"
.ytm-header {
  border: none;
  box-shadow: none;
  background-image: none;
  transition: background-color 220ms ease, color 220ms ease;
}

.ytm-shell {
  transition: background-color 220ms ease, color 220ms ease;
}
"#;

/// Shared UI state owned by the primary GTK main thread.
/// Phase 2 (media bridge) and Phase 3 (tray / MPRIS) attach directly here.
pub struct AppState {
    pub window: RefCell<Option<adw::ApplicationWindow>>,
    pub webview: RefCell<Option<WebView>>,
    pub media_bus: PlayerStateBus,
    pub player_controller: RefCell<Option<PlayerController>>,
    hold_guard: RefCell<Option<gio::ApplicationHoldGuard>>,
    shutdown_tx: watch::Sender<bool>,
    services_started: RefCell<bool>,
    theme_provider: RefCell<Option<gtk4::CssProvider>>,
    last_surface: RefCell<Option<SurfaceColor>>,
}

impl AppState {
    pub fn new() -> Rc<Self> {
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        Rc::new(Self {
            window: RefCell::new(None),
            webview: RefCell::new(None),
            media_bus: PlayerStateBus::new(),
            player_controller: RefCell::new(None),
            hold_guard: RefCell::new(None),
            shutdown_tx,
            services_started: RefCell::new(false),
            theme_provider: RefCell::new(None),
            last_surface: RefCell::new(None),
        })
    }

    fn on_media_state(&self, state: PlayerState) {
        let prev = self.media_bus.current();
        if self.media_bus.update(state) {
            let current = self.media_bus.current();
            let significant_change = prev.title != current.title
                || prev.artist != current.artist
                || prev.album != current.album
                || prev.is_playing != current.is_playing;

            if significant_change {
                debug!(
                    title = ?current.title,
                    artist = ?current.artist,
                    album = ?current.album,
                    is_playing = current.is_playing,
                    "Media state updated"
                );
            } else {
                tracing::trace!(
                    position_ms = ?current.position_ms,
                    duration_ms = ?current.duration_ms,
                    "Media position updated"
                );
            }
        }
    }

    /// Cleanly stop background D-Bus services, release the GTK hold guard,
    /// and quit the `adw::Application`.
    pub fn quit_app(&self, app: &adw::Application) {
        let _ = self.shutdown_tx.send(true);
        if self.hold_guard.borrow_mut().take().is_some() {
            debug!("Released application hold guard");
        }
        info!("Terminating application");
        app.quit();
    }

    /// Start background MPRIS2 (`mpris-server`) service on a dedicated
    /// lightweight Tokio runtime thread.
    fn start_background_services(self: &Rc<Self>, app: &adw::Application) {
        if *self.services_started.borrow() {
            return;
        }
        *self.services_started.borrow_mut() = true;

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<PlayerCommand>();

        let state_weak = Rc::downgrade(self);
        let app_clone = app.clone();
        glib::MainContext::default().spawn_local(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                if let Some(state) = state_weak.upgrade() {
                    state.handle_command(&app_clone, cmd);
                } else {
                    break;
                }
            }
        });

        let mpris_state_rx = self.media_bus.subscribe();
        let mpris_shutdown_rx = self.shutdown_tx.subscribe();
        let mpris_cmd_tx = cmd_tx;

        std::thread::Builder::new()
            .name("ytm-dbus".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        tracing::error!(error = %err, "Failed to start Tokio runtime for MPRIS2");
                        return;
                    }
                };

                runtime.block_on(async move {
                    mpris::run(mpris_state_rx, mpris_cmd_tx, mpris_shutdown_rx).await;
                });
            })
            .expect("failed to spawn ytm-dbus background thread");
    }

    /// Dispatch a `PlayerCommand` on the GTK main thread.
    pub fn handle_command(self: &Rc<Self>, app: &adw::Application, cmd: PlayerCommand) {
        match cmd {
            PlayerCommand::ShowWindow => self.show_window(app),
            PlayerCommand::Quit => self.quit_app(app),
            transport_cmd => {
                if let Some(controller) = self.player_controller.borrow().as_ref() {
                    controller.execute(transport_cmd);
                }
            }
        }
    }

    /// Install the structural CSS provider and runtime dynamic theme provider once.
    fn install_css_providers(&self) {
        if self.theme_provider.borrow().is_some() {
            return;
        }

        let Some(display) = gdk::Display::default() else {
            return;
        };

        let base_provider = gtk4::CssProvider::new();
        base_provider.load_from_string(BASE_SHELL_CSS);
        gtk4::style_context_add_provider_for_display(
            &display,
            &base_provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        let dynamic_provider = gtk4::CssProvider::new();
        gtk4::style_context_add_provider_for_display(
            &display,
            &dynamic_provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );

        *self.theme_provider.borrow_mut() = Some(dynamic_provider);
    }

    /// Update the runtime CSS provider and Libadwaita color scheme to match
    /// the webpage's live computed surface colour.
    fn apply_surface_theme(&self, color: SurfaceColor) {
        {
            let mut last = self.last_surface.borrow_mut();
            if *last == Some(color) {
                return;
            }
            *last = Some(color);
        }

        let bg = color.to_css_rgb();
        let fg = color.contrast_fg_css();
        let css = format!(
            ".ytm-header, .ytm-shell {{ background-color: {bg}; color: {fg}; }}"
        );

        if let Some(provider) = self.theme_provider.borrow().as_ref() {
            provider.load_from_string(&css);
        }

        let style_manager = adw::StyleManager::default();
        let scheme = if color.is_dark() {
            adw::ColorScheme::ForceDark
        } else {
            adw::ColorScheme::ForceLight
        };
        style_manager.set_color_scheme(scheme);

        debug!(bg = %bg, dark = color.is_dark(), "Updated dynamic shell theme");
    }

    /// Ensure the daemon stays alive after the main window is hidden or closed.
    fn acquire_hold(&self, app: &adw::Application) {
        let mut guard = self.hold_guard.borrow_mut();
        if guard.is_none() {
            *guard = Some(app.hold());
            debug!("Acquired application hold guard for background lifecycle");
        }
    }

    /// Build the window once and attach the close-request handler that hides
    /// instead of destroying the window.
    fn ensure_window(self: &Rc<Self>, app: &adw::Application) -> adw::ApplicationWindow {
        if let Some(existing) = self.window.borrow().as_ref() {
            return existing.clone();
        }

        self.install_css_providers();

        let header = adw::HeaderBar::new();
        header.add_css_class("ytm-header");

        let theme_state_weak = Rc::downgrade(self);
        let media_state_weak = Rc::downgrade(self);
        let webview = webview::build_webview(
            move |color| {
                if let Some(state) = theme_state_weak.upgrade() {
                    state.apply_surface_theme(color);
                }
            },
            move |media_state| {
                if let Some(state) = media_state_weak.upgrade() {
                    state.on_media_state(media_state);
                }
            },
        );

        let toolbar_view = adw::ToolbarView::new();
        toolbar_view.set_top_bar_style(adw::ToolbarStyle::Flat);
        toolbar_view.add_top_bar(&header);
        toolbar_view.set_content(Some(&webview));

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title(APP_TITLE)
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .content(&toolbar_view)
            .build();
        window.add_css_class("ytm-shell");

        window.connect_close_request(|win| {
            debug!("Window close requested; hiding to background");
            win.set_visible(false);
            glib::Propagation::Stop
        });

        let controller = PlayerController::new(&webview);
        *self.player_controller.borrow_mut() = Some(controller);
        *self.webview.borrow_mut() = Some(webview);
        *self.window.borrow_mut() = Some(window.clone());

        info!("Created main application window");
        window
    }

    pub fn show_window(self: &Rc<Self>, app: &adw::Application) {
        let window = self.ensure_window(app);
        window.set_visible(true);
        window.present();
        debug!("Presented main application window");
    }
}

pub fn run() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    cli::register_options(&app);

    let state = AppState::new();

    {
        let state = Rc::clone(&state);
        app.connect_startup(move |app| {
            info!(app_id = APP_ID, "Starting application");
            state.acquire_hold(app);
            state.start_background_services(app);
        });
    }

    {
        let state = Rc::clone(&state);
        app.connect_command_line(move |app, cmd| {
            let opts = cli::parse_command_line(cmd);
            let is_remote = cmd.is_remote();
            debug!(
                is_remote,
                minimized = opts.minimized,
                quit = opts.quit,
                "Handling command line"
            );

            if opts.quit {
                info!(is_remote, "Quit requested via CLI");
                state.quit_app(app);
                return glib::ExitCode::SUCCESS;
            }

            if opts.minimized {
                info!("Running in background (--minimized)");
                return glib::ExitCode::SUCCESS;
            }

            app.activate();
            glib::ExitCode::SUCCESS
        });
    }

    {
        let state = Rc::clone(&state);
        app.connect_activate(move |app| {
            state.show_window(app);
        });
    }

    app.run()
}
