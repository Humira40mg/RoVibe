//! The window's look: the "Rétro 70" art direction (wood, cream, orange, mustard and teal; Fraunces
//! titles, Nunito text). The two fonts ship inside the binary (SIL Open Font License, `fonts/`) and
//! are handed to fontconfig for this process only, so nothing is installed on the system.
//!
//! libadwaita's colours are overridden by name: CSS variables from libadwaita 1.6, `@define-color`
//! before (both cannot share one style sheet without warnings, so the right one is picked at start).

use std::path::PathBuf;

use gtk::glib;
use gtk::prelude::*;

const FONTS: [(&str, &[u8]); 2] = [
    ("Fraunces.ttf", include_bytes!("../fonts/Fraunces.ttf")),
    ("Nunito.ttf", include_bytes!("../fonts/Nunito.ttf")),
];

/// Titles (and the office's signs).
pub const TITLE_FONT: &str = "Fraunces";
/// Everything else.
pub const TEXT_FONT: &str = "Nunito";

#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcConfigAppFontAddFile(config: *mut std::ffi::c_void, file: *const u8) -> i32;
}

/// Makes the two fonts available to this process. Call before GTK draws any text.
pub fn register_fonts() {
    let dir = glib::user_cache_dir().join("rovibe").join("fonts");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    for (name, bytes) in FONTS {
        let path: PathBuf = dir.join(name);
        let same = std::fs::metadata(&path).is_ok_and(|m| m.len() == bytes.len() as u64);
        if !same {
            let tmp = dir.join(format!(".{name}.tmp"));
            if std::fs::write(&tmp, bytes).is_err() || std::fs::rename(&tmp, &path).is_err() {
                continue;
            }
        }
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else {
            continue;
        };
        // SAFETY: a NUL-terminated path; NULL = the current configuration (fontconfig copies it).
        let ok = unsafe { FcConfigAppFontAddFile(std::ptr::null_mut(), c.as_ptr().cast()) };
        if ok == 0 {
            eprintln!("rovibe-app: could not load the font {}", path.display());
        }
    }
}

/// The palette, shared with the drawn office (office.rs) and the stylesheet.
pub mod color {
    pub const INK: &str = "#2a1a10";
    pub const WOOD: &str = "#3a2416";
    pub const WOOD_MID: &str = "#5a3520";
    pub const CREAM: &str = "#f3e3c3";
    pub const ORANGE: &str = "#e8622c";
    pub const MUSTARD: &str = "#f2b33d";
    pub const RED: &str = "#c8341c";
    pub const OLIVE: &str = "#9bc53d";
}

/// libadwaita's named colours, as (name, value).
fn named_colors() -> Vec<(&'static str, &'static str)> {
    use color::*;
    vec![
        ("accent_bg_color", ORANGE),
        ("accent_fg_color", "#fff4d6"),
        ("accent_color", ORANGE),
        ("destructive_bg_color", RED),
        ("destructive_fg_color", "#fff4d6"),
        ("destructive_color", "#ff7b5c"),
        ("success_bg_color", "#6d9a20"),
        ("success_fg_color", "#fff4d6"),
        ("success_color", OLIVE),
        ("warning_bg_color", MUSTARD),
        ("warning_fg_color", INK),
        ("warning_color", MUSTARD),
        ("error_bg_color", RED),
        ("error_fg_color", "#fff4d6"),
        ("error_color", "#ff7b5c"),
        ("window_bg_color", WOOD),
        ("window_fg_color", CREAM),
        ("view_bg_color", "#2f1d12"),
        ("view_fg_color", CREAM),
        ("headerbar_bg_color", INK),
        ("headerbar_fg_color", CREAM),
        ("headerbar_border_color", INK),
        ("headerbar_backdrop_color", INK),
        ("headerbar_shade_color", "transparent"),
        ("headerbar_darker_shade_color", "transparent"),
        ("sidebar_bg_color", INK),
        ("sidebar_fg_color", CREAM),
        ("sidebar_backdrop_color", INK),
        ("sidebar_shade_color", "transparent"),
        ("card_bg_color", CREAM),
        ("card_fg_color", WOOD),
        ("card_shade_color", "rgba(0,0,0,0.25)"),
        ("dialog_bg_color", WOOD),
        ("dialog_fg_color", CREAM),
        ("popover_bg_color", INK),
        ("popover_fg_color", CREAM),
        ("popover_shade_color", "rgba(0,0,0,0.3)"),
        ("thumbnail_bg_color", WOOD_MID),
        ("thumbnail_fg_color", CREAM),
        ("shade_color", "rgba(0,0,0,0.3)"),
        ("scrollbar_outline_color", "transparent"),
    ]
}

/// The colour declarations for the running libadwaita.
fn colors_css() -> String {
    let vars = adw::major_version() > 1 || adw::minor_version() >= 6;
    let mut s = String::new();
    if vars {
        s.push_str(":root {\n");
        for (n, v) in named_colors() {
            s.push_str(&format!("  --{}: {v};\n", n.replace('_', "-")));
        }
        s.push_str("}\n");
    } else {
        for (n, v) in named_colors() {
            s.push_str(&format!("@define-color {n} {v};\n"));
        }
    }
    s
}

/// Loads the colours, then the app's stylesheet, for the whole display.
pub fn install() {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    gtk::Settings::for_display(&display).set_gtk_font_name(Some(&format!("{TEXT_FONT} 11")));
    let colors = gtk::CssProvider::new();
    colors.load_from_string(&colors_css());
    let css = gtk::CssProvider::new();
    css.load_from_string(&format!(
        "{}{}",
        include_str!("style.css"),
        crate::note_graph::kinds_css()
    ));
    for p in [&colors, &css] {
        gtk::style_context_add_provider_for_display(
            &display,
            p,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// The three stripes under the header bar (orange, mustard, red).
pub fn stripes() -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    b.add_css_class("rv-stripes");
    for c in ["rv-stripe-1", "rv-stripe-2", "rv-stripe-3"] {
        let s = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        s.add_css_class(c);
        b.append(&s);
    }
    b.upcast()
}
