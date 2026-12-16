//! `rovibe-app`: the RoVibe window (GTK4 + libadwaita + VTE).
//!
//! Resource rules (plan §2, §3): no timer runs while nothing changes; hidden pages are unmapped by GTK and
//! never redraw; data is reloaded on events (focus, user actions, inotify on the database), not by polling.
//! The only periodic wake-up is a 30 s tick while a lock is held, to update the time left.

#[macro_use]
extern crate rovibe_core;

mod account_button;
mod add_game;
mod app;
mod assets_page;
mod blender_page;
mod chat;
mod dialogs;
mod discord;
mod docs_group;
mod game_edit;
mod gdd_window;
mod library_page;
mod mcp_page;
mod memory_page;
mod office;
mod palette;
mod ptt;
mod publish;
mod stats_page;
mod studio_page;
mod team_page;
mod terminals;

use adw::prelude::*;

pub const APP_ID: &str = "io.github.humira40mg.RoVibe";

/// Set by Settings when the language changed and the user asked to restart now.
pub static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn main() -> gtk::glib::ExitCode {
    // Measured on the target laptop (docs/MEASUREMENTS.md): the Cairo renderer uses ~12 MB less and
    // 20x less idle CPU than the GL renderers, and this UI is text and lists. Respect an explicit choice.
    if std::env::var_os("GSK_RENDERER").is_none() {
        // SAFETY: called before any other thread exists (GTK is not initialised yet).
        unsafe { std::env::set_var("GSK_RENDERER", "cairo") };
    }
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_startup(|_| {
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
        // The installed icon (hicolor theme) for the window, so window managers and task bars show it.
        gtk::Window::set_default_icon_name(APP_ID);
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
            Ok(a) => {
                let a2 = a.clone();
                a.window.connect_close_request(move |_| {
                    a2.release_own_locks();
                    discord::stop();
                    gtk::glib::Propagation::Proceed
                });
                a.window.present()
            }
            Err(e) => {
                eprintln!("rovibe-app: {e:#}");
                app.quit();
            }
        }
    });
    app.connect_shutdown(|_| discord::stop());
    let code = app.run();
    drop(app);
    if RESTART.load(std::sync::atomic::Ordering::SeqCst) {
        restart();
    }
    code
}

/// Starts RoVibe again once this process is gone (GApplication allows one window process).
fn restart() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let r = std::process::Command::new("sh")
        .arg("-c")
        .arg(r#"sleep 0.5; exec "$0" "$@""#)
        .arg(exe)
        .args(std::env::args_os().skip(1))
        .stdin(std::process::Stdio::null())
        .spawn();
    if let Err(e) = r {
        eprintln!("rovibe-app: could not restart: {e}");
    }
}
