use gtk4::gio::prelude::*;
use gtk4::glib;
use gtk4::{gio, glib::OptionArg, glib::OptionFlags};
use libadwaita as adw;

pub const OPT_MINIMIZED: &str = "minimized";
pub const OPT_QUIT: &str = "quit";

#[derive(Debug, Clone, Copy, Default)]
pub struct CliOptions {
    pub minimized: bool,
    pub quit: bool,
}

/// Register CLI flags on the `adw::Application` so GIO parses them
/// uniformly for both the primary instance and remote invocations.
pub fn register_options(app: &adw::Application) {
    app.add_main_option(
        OPT_MINIMIZED,
        glib::Char::from(0),
        OptionFlags::NONE,
        OptionArg::None,
        "Start in the background without showing the main window",
        None,
    );
    app.add_main_option(
        OPT_QUIT,
        glib::Char::from(0),
        OptionFlags::NONE,
        OptionArg::None,
        "Quit the running ytm instance",
        None,
    );
}

/// Extract parsed CLI flags from a `gio::ApplicationCommandLine`.
pub fn parse_command_line(cmd: &gio::ApplicationCommandLine) -> CliOptions {
    let dict = cmd.options_dict();
    CliOptions {
        minimized: dict.contains(OPT_MINIMIZED),
        quit: dict.contains(OPT_QUIT),
    }
}
