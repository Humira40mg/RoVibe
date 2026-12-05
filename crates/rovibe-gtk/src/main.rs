//! `rovibe-app`: the RoVibe window (GTK4 + libadwaita + VTE).
//!
//! Resource rules (plan §2, §3): no timer runs while nothing changes; hidden pages are unmapped by GTK and
//! never redraw; data is reloaded on events (focus, user actions), not by polling.

mod app;
mod dialogs;
mod palette;
mod terminals;

use adw::prelude::*;

pub const APP_ID: &str = "io.github.humira40mg.RoVibe";

fn main() -> gtk::glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|_| {
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &css,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });
    // A second `rovibe-app` only raises the existing window (GApplication uniqueness).
    app.connect_activate(|app| {
        if let Some(w) = app.active_window() {
            w.present();
            return;
        }
        match app::App::build(app) {
            Ok(a) => a.window.present(),
            Err(e) => {
                eprintln!("rovibe-app: {e:#}");
                app.quit();
            }
        }
    });
    app.run()
}
