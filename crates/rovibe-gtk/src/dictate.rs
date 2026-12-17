//! A microphone button for the window's text fields: press it, talk, press it again; whisper.cpp on this
//! computer writes what was said at the cursor (docs/VOICE.md). One recording at a time in the whole
//! window: starting another field's microphone finishes the first one.
//!
//! - [`row`]: an `adw::EntryRow` gets the button as a suffix;
//! - [`button`]: a button to place next to any other `gtk::Editable` (a `gtk::Entry`…);
//! - [`frame`]: a multi-line `gtk::TextView` gets the button in its bottom-right corner.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::config::VoiceSettings;
use rovibe_core::voice;

use crate::dialogs::Shared;

const MIC: &str = "audio-input-microphone-symbolic";
const STOP: &str = "media-playback-stop-symbolic";

/// Where the words go.
#[derive(Clone)]
enum Target {
    View(glib::WeakRef<gtk::TextView>),
    Edit(glib::WeakRef<gtk::Editable>),
}

struct Recording {
    child: std::process::Child,
    wav: PathBuf,
    voice: VoiceSettings,
    button: gtk::ToggleButton,
    target: Target,
}

thread_local! {
    static CTX: RefCell<Option<Shared>> = const { RefCell::new(None) };
    static ACTIVE: RefCell<Option<Recording>> = const { RefCell::new(None) };
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

/// Gives the buttons the window's settings (read when a button is pressed, so a change applies at once).
pub fn init(ctx: Shared) {
    CTX.with(|c| *c.borrow_mut() = Some(ctx));
}

/// The settings to dictate with and the folder for the recording.
fn settings() -> Option<(VoiceSettings, PathBuf)> {
    CTX.with(|c| {
        c.borrow().as_ref().map(|ctx| {
            let ctx = ctx.borrow();
            (
                voice::following_window(&ctx.config.voice, &ctx.config.ui.language),
                ctx.paths.state_dir.join("voice"),
            )
        })
    })
}

/// The microphone button for `editable` (a `gtk::Entry`, `gtk::Text`…), to place next to it.
pub fn button(editable: &impl IsA<gtk::Editable>) -> gtk::ToggleButton {
    let target = Target::Edit(editable.upcast_ref::<gtk::Editable>().downgrade());
    mic(target)
}

/// Adds the microphone at the end of an entry row.
pub fn row(row: &adw::EntryRow) {
    let b = button(row);
    row.add_suffix(&b);
}

/// Adds the microphone to the bottom-right corner of a text view; `outer` is the widget that holds
/// the view (its scrolled window). Put the returned overlay where `outer` would have gone.
pub fn frame(view: &gtk::TextView, outer: &impl IsA<gtk::Widget>) -> gtk::Overlay {
    let b = mic(Target::View(view.downgrade()));
    b.set_halign(gtk::Align::End);
    b.set_valign(gtk::Align::End);
    b.set_margin_end(6);
    b.set_margin_bottom(6);
    // The text never runs under the button.
    view.set_right_margin(view.right_margin().max(40));
    let o = gtk::Overlay::new();
    o.set_child(Some(outer));
    o.add_overlay(&b);
    o
}

fn mic(target: Target) -> gtk::ToggleButton {
    let b = gtk::ToggleButton::new();
    b.set_icon_name(MIC);
    b.add_css_class("flat");
    b.add_css_class("circular");
    b.add_css_class("rv-mic");
    b.set_valign(gtk::Align::Center);
    b.set_focus_on_click(false);
    b.set_tooltip_text(Some(tr!(
        "Dictate: press, talk, press again (local whisper.cpp)"
    )));
    b.update_property(&[gtk::accessible::Property::Label(tr!("Dictate"))]);
    b.connect_toggled(move |b| toggled(b, &target));
    // The field goes away while recording (dialog closed): what was said still goes into it.
    b.connect_unmap(|b| {
        if is_recording(b) {
            finish();
        }
    });
    b
}

fn is_recording(b: &gtk::ToggleButton) -> bool {
    ACTIVE.with(|a| a.borrow().as_ref().is_some_and(|r| &r.button == b))
}

fn toggled(b: &gtk::ToggleButton, target: &Target) {
    if !b.is_active() {
        if is_recording(b) {
            finish();
        }
        return;
    }
    if is_recording(b) {
        return;
    }
    // Another field was recording: its words go into it first.
    finish();
    let Some((v, dir)) = settings() else {
        b.set_active(false);
        return;
    };
    let missing = voice::dictation_missing(&v);
    if !missing.is_empty() {
        b.set_active(false);
        tell(
            b,
            &format!(
                "{} {}\n\n{}",
                tr!("Dictation is not set up:"),
                missing.join("\n"),
                tr!(
                    "See docs/VOICE.md: a recorder, whisper.cpp and a model, all on this computer."
                )
            ),
        );
        return;
    }
    let n = COUNT.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    let wav = dir.join(format!("dictation-{}-{n}.wav", std::process::id()));
    match voice::start(&v, &wav) {
        Ok(child) => {
            b.set_icon_name(STOP);
            b.remove_css_class("flat");
            b.add_css_class("destructive-action");
            b.set_tooltip_text(Some(tr!("Recording: press again to write it")));
            ACTIVE.with(|a| {
                *a.borrow_mut() = Some(Recording {
                    child,
                    wav,
                    voice: v,
                    button: b.clone(),
                    target: target.clone(),
                })
            });
        }
        Err(e) => {
            b.set_active(false);
            tell(b, &format!("{e:#}"));
        }
    }
}

/// Stops the recording under way, if any, and writes what was said into its field.
fn finish() {
    let Some(r) = ACTIVE.with(|a| a.borrow_mut().take()) else {
        return;
    };
    let b = r.button.clone();
    b.remove_css_class("destructive-action");
    b.add_css_class("flat");
    b.set_icon_name(MIC);
    if b.is_active() {
        b.set_active(false);
    }
    b.set_sensitive(false);
    b.set_tooltip_text(Some(tr!("Transcribing…")));
    let (child, wav, v, target) = (r.child, r.wav, r.voice, r.target);
    glib::spawn_future_local(async move {
        let res = gio::spawn_blocking(move || {
            voice::stop(child);
            let r = voice::transcribe(&v, &wav);
            let _ = std::fs::remove_file(&wav);
            r
        })
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("the transcription stopped")));
        b.set_sensitive(true);
        b.set_tooltip_text(Some(tr!(
            "Dictate: press, talk, press again (local whisper.cpp)"
        )));
        match res {
            Ok(t) if t.trim().is_empty() => tell(&b, tr!("Nothing heard")),
            Ok(t) => {
                if !put(&target, &t) {
                    b.clipboard().set_text(&t);
                    tell(&b, tr!("The field is gone: the text is in the clipboard"));
                }
            }
            Err(e) => tell(&b, &format!("{e:#}")),
        }
    });
}

fn put(target: &Target, text: &str) -> bool {
    match target {
        Target::View(w) => w.upgrade().map(|v| into_view(&v, text)).is_some(),
        Target::Edit(w) => w.upgrade().map(|e| into_editable(&e, text)).is_some(),
    }
}

/// A space before the words when the text before the cursor does not end with one.
fn spaced(before: Option<char>, text: &str) -> String {
    match before {
        Some(c) if !c.is_whitespace() => format!(" {}", text.trim()),
        _ => text.trim().to_string(),
    }
}

/// Puts dictated text at the cursor of a text view.
pub fn into_view(v: &gtk::TextView, text: &str) {
    let buf = v.buffer();
    let at = buf.iter_at_mark(&buf.get_insert());
    let mut before = at;
    let prev = before.backward_char().then(|| before.char());
    buf.insert_at_cursor(&spaced(prev, text));
    v.grab_focus();
}

/// Puts dictated text at the cursor of an entry.
pub fn into_editable(e: &gtk::Editable, text: &str) {
    let mut pos = e.position();
    let prev = (pos > 0)
        .then(|| e.chars(pos - 1, pos).chars().next())
        .flatten();
    e.insert_text(&spaced(prev, text), &mut pos);
    // Focusing an entry selects all its text: keep the cursor after the words instead.
    e.grab_focus();
    e.select_region(pos, pos);
    e.set_position(pos);
}

/// Puts text into the window's focused text field, if one has the focus (not a password). For the
/// push-to-talk key.
pub fn into_focus(window: &impl IsA<gtk::Window>, text: &str) -> bool {
    let Some(focus) = gtk::prelude::GtkWindowExt::focus(window.as_ref()) else {
        return false;
    };
    if let Some(v) = focus.downcast_ref::<gtk::TextView>() {
        if !v.is_editable() {
            return false;
        }
        into_view(v, text);
        return true;
    }
    if let Some(t) = focus.downcast_ref::<gtk::Text>() {
        if !t.property::<bool>("visibility") || !t.is_editable() {
            return false;
        }
        into_editable(t.upcast_ref(), text);
        return true;
    }
    false
}

/// A short message under the button (works in dialogs and other windows, where no toast shows).
fn tell(b: &gtk::ToggleButton, text: &str) {
    let l = gtk::Label::new(Some(text));
    l.set_wrap(true);
    l.set_max_width_chars(48);
    l.set_xalign(0.0);
    l.set_margin_top(6);
    l.set_margin_bottom(6);
    l.set_margin_start(6);
    l.set_margin_end(6);
    let p = gtk::Popover::new();
    p.set_child(Some(&l));
    p.set_parent(b);
    p.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    p.popup();
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_space_only_when_needed() {
        assert_eq!(super::spaced(None, " hello "), "hello");
        assert_eq!(super::spaced(Some('.'), "Big one"), " Big one");
        assert_eq!(super::spaced(Some(' '), "Big one"), "Big one");
        assert_eq!(super::spaced(Some('\n'), "Big one"), "Big one");
    }
}
