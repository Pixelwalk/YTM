mod app;
mod cli;
mod media;
mod mpris;
mod webview;

use gtk4::glib;
use tracing_subscriber::EnvFilter;

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("ytm=info"));

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .init();
}

fn main() -> glib::ExitCode {
    init_tracing();
    app::run()
}
