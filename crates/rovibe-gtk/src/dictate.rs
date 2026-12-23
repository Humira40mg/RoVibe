//! Dictation in the window's text fields, like Claude Code's voice mode: hold Space in a field (a short
//! press still types a space) or press its microphone, talk, let go (or press again); whisper.cpp on this
//! computer writes what was said at the cursor (docs/VOICE.md).
//!
//! - One recording at a time; a new one can start while the last one is still being transcribed.
//!   Transcriptions run one after another, so the texts arrive in the order they were said.
//! - While a field's words are being transcribed, its microphone turns into a spinning wheel.
//!
//! - [`row`]: an `adw::EntryRow` gets the button as a suffix;
//! - [`button`]: a button to place next to any other `gtk::Editable` (a `gtk::Entry`…);
//! - [`frame`]: a multi-line `gtk::TextView` gets the button in its bottom-right corner;
//! - [`view_button`]: the button of a text view, placed by the caller.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use rovibe_core::config::VoiceSettings;
use rovibe_core::voice;

use crate::dialogs::Shared;

const MIC: &str = "audio-input-microphone-symbolic";
const STOP: &str = "media-playback-stop-symbolic";
/// How long Space must stay down before it dictates instead of typing a space.
const HOLD: Duration = Duration::from_millis(400);

/// Where the words go.
#[derive(Clone)]
enum Target {
    View(glib::WeakRef<gtk::TextView>),
    Edit(glib::WeakRef<gtk::Editable>),
}

/// Receives the words when the field is gone (its page or dialog closed meanwhile).
pub type Fallback = Rc<dyn Fn(&str)>;

struct Dest {
    target: Target,
    fallback: Option<Fallback>,
}

struct Recording {
    child: std::process::Child,
    wav: PathBuf,
    voice: VoiceSettings,
    button: gtk::ToggleButton,
    dest: Rc<Dest>,
}

thread_local! {
    static CTX: RefCell<Option<Shared>> = const { RefCell::new(None) };
    static ACTIVE: RefCell<Option<Recording>> = const { RefCell::new(None) };
    /// Recordings waiting for transcription, oldest first.
    static QUEUE: RefCell<VecDeque<Recording>> = const { RefCell::new(VecDeque::new()) };
    /// The button of the recording being transcribed now.
    static WORKING: RefCell<Option<gtk::ToggleButton>> = const { RefCell::new(None) };
    static COUNT: Cell<u64> = const { Cell::new(0) };
    /// Whether dictation is set up, checked at most every 20 s (Space is pressed often).
    static READY: RefCell<Option<(Instant, bool)>> = const { RefCell::new(None) };
}

/// Gives the buttons the window's settings (read when a button is pressed, so a change applies at once).
pub fn init(ctx: Shared) {
    CTX.with(|c| *c.borrow_mut() = Some(ctx));
    // Voxtral's server, when RoVibe started it, stops after `[voice.voxtral] idle_minutes` unused.
    glib::timeout_add_seconds_local(60, || {
        if let Some((v, _)) = settings() {
            gio::spawn_blocking(move || rovibe_core::voxtral::stop_idle(&v.voxtral, false));
        }
        glib::ControlFlow::Continue
    });
}

/// Stops the Voxtral server RoVibe started, if any (the window closes); never another program's.
pub fn stop_own_server() {
    if let Some((v, _)) = settings() {
        rovibe_core::voxtral::stop_idle(&v.voxtral, true);
    }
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

fn ready() -> bool {
    if let Some((at, ok)) = READY.with(|r| *r.borrow())
        && at.elapsed() < Duration::from_secs(20)
    {
        return ok;
    }
    let ok = settings().is_some_and(|(v, _)| voice::dictation_missing(&v).is_empty());
    READY.with(|r| *r.borrow_mut() = Some((Instant::now(), ok)));
    ok
}

fn hold_space_on() -> bool {
    CTX.with(|c| {
        c.borrow()
            .as_ref()
            .is_some_and(|ctx| ctx.borrow().config.voice.hold_space)
    })
}

/// The microphone button for `editable` (a `gtk::Entry`, `gtk::Text`…), to place next to it. Holding
/// Space in it dictates too.
pub fn button(editable: &(impl IsA<gtk::Editable> + IsA<gtk::Widget>)) -> gtk::ToggleButton {
    let dest = Rc::new(Dest {
        target: Target::Edit(editable.upcast_ref::<gtk::Editable>().downgrade()),
        fallback: None,
    });
    let b = mic(dest.clone());
    hold_space(editable.upcast_ref::<gtk::Widget>(), &b, dest);
    b
}

/// Adds the microphone at the end of an entry row.
pub fn row(row: &adw::EntryRow) {
    let b = button(row);
    row.add_suffix(&b);
}

/// The microphone button for a text view, to place by the caller; `fallback` gets the words if the view
/// is gone when they are ready (else they go to the clipboard). Holding Space in it dictates too.
pub fn view_button(view: &gtk::TextView, fallback: Option<Fallback>) -> gtk::ToggleButton {
    let dest = Rc::new(Dest {
        target: Target::View(view.downgrade()),
        fallback,
    });
    let b = mic(dest.clone());
    hold_space(view.upcast_ref(), &b, dest);
    b
}

/// Adds the microphone to the bottom-right corner of a text view; `outer` is the widget that holds
/// the view (its scrolled window). Put the returned overlay where `outer` would have gone.
pub fn frame(view: &gtk::TextView, outer: &impl IsA<gtk::Widget>) -> gtk::Overlay {
    let b = view_button(view, None);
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

fn idle_tooltip() -> &'static str {
    tr!("Dictate: hold Space in the field, or press here, talk, press again (local whisper.cpp)")
}

fn mic(dest: Rc<Dest>) -> gtk::ToggleButton {
    let b = gtk::ToggleButton::new();
    b.set_icon_name(MIC);
    b.add_css_class("flat");
    b.add_css_class("circular");
    b.add_css_class("rv-mic");
    b.set_valign(gtk::Align::Center);
    b.set_focus_on_click(false);
    b.set_tooltip_text(Some(idle_tooltip()));
    b.update_property(&[gtk::accessible::Property::Label(tr!("Dictate"))]);
    b.connect_toggled(move |b| toggled(b, &dest));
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

/// Recordings of `b` waiting for or in transcription.
fn pending(b: &gtk::ToggleButton) -> usize {
    let queued = QUEUE.with(|q| q.borrow().iter().filter(|r| &r.button == b).count());
    let working = WORKING.with(|w| w.borrow().as_ref() == Some(b));
    queued + usize::from(working)
}

/// Shows the button's state: recording (stop, red), transcribing (a spinning wheel), or idle.
fn refresh(b: &gtk::ToggleButton) {
    if is_recording(b) {
        b.set_icon_name(STOP);
        b.remove_css_class("flat");
        b.add_css_class("destructive-action");
        b.set_tooltip_text(Some(tr!(
            "Recording: let go of Space, or press here, to write it"
        )));
        return;
    }
    b.remove_css_class("destructive-action");
    b.add_css_class("flat");
    if pending(b) > 0 {
        if b.child().and_downcast::<gtk::Spinner>().is_none() {
            let s = gtk::Spinner::new();
            s.start();
            b.set_child(Some(&s));
        }
        b.set_tooltip_text(Some(tr!(
            "Transcribing… (you can already dictate the next part)"
        )));
    } else {
        b.set_icon_name(MIC);
        b.set_tooltip_text(Some(idle_tooltip()));
    }
}

fn toggled(b: &gtk::ToggleButton, dest: &Rc<Dest>) {
    if !b.is_active() {
        if is_recording(b) {
            finish();
        }
        return;
    }
    if is_recording(b) {
        return;
    }
    // Another field was recording: its words are written first.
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
            ACTIVE.with(|a| {
                *a.borrow_mut() = Some(Recording {
                    child,
                    wav,
                    voice: v,
                    button: b.clone(),
                    dest: dest.clone(),
                })
            });
            refresh(b);
        }
        Err(e) => {
            b.set_active(false);
            tell(b, &format!("{e:#}"));
        }
    }
}

/// Stops the recording under way, if any, at once, and queues its transcription.
fn finish() {
    let Some(r) = ACTIVE.with(|a| a.borrow_mut().take()) else {
        return;
    };
    voice::interrupt(&r.child);
    let b = r.button.clone();
    QUEUE.with(|q| q.borrow_mut().push_back(r));
    if b.is_active() {
        b.set_active(false);
    }
    refresh(&b);
    work();
}

/// Transcribes the queued recordings one after another, so their texts arrive in order.
fn work() {
    if WORKING.with(|w| w.borrow().is_some()) {
        return;
    }
    let Some(r) = QUEUE.with(|q| q.borrow_mut().pop_front()) else {
        return;
    };
    let b = r.button.clone();
    WORKING.with(|w| *w.borrow_mut() = Some(b.clone()));
    let (child, wav, v, dest) = (r.child, r.wav, r.voice, r.dest);
    glib::spawn_future_local(async move {
        let res = gio::spawn_blocking(move || {
            voice::wait_stopped(child);
            let r = voice::transcribe(&v, &wav);
            let _ = std::fs::remove_file(&wav);
            r
        })
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("the transcription stopped")));
        WORKING.with(|w| *w.borrow_mut() = None);
        refresh(&b);
        match res {
            Ok(t) if t.trim().is_empty() => tell(&b, tr!("Nothing heard")),
            Ok(t) => {
                if !put(&dest.target, &t) {
                    match &dest.fallback {
                        Some(f) => f(&t),
                        None => {
                            b.clipboard().set_text(&t);
                            tell(&b, tr!("The field is gone: the text is in the clipboard"));
                        }
                    }
                }
            }
            Err(e) => tell(&b, &voice::told(&e, rovibe_core::i18n::language())),
        }
        work();
    });
}

// ------------------------------------------------------------------------------- holding Space

#[derive(Default)]
struct Hold {
    /// Space is down.
    down: Cell<bool>,
    /// This press types normally (dictation not set up, or another key came in between).
    pass: Cell<bool>,
    /// This press is dictating.
    dictating: Cell<bool>,
    timer: RefCell<Option<glib::SourceId>>,
}

impl Hold {
    fn cancel_timer(&self) {
        if let Some(t) = self.timer.borrow_mut().take() {
            t.remove();
        }
    }
}

/// Holding Space in `widget` (an entry, entry row or text view) records with `b`; letting go writes.
fn hold_space(widget: &gtk::Widget, b: &gtk::ToggleButton, dest: Rc<Dest>) {
    let st = Rc::new(Hold::default());
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    {
        let (st, b) = (st.clone(), b.clone());
        keys.connect_key_pressed(move |_, k, _, mods| {
            let plain = !mods.intersects(
                gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::ALT_MASK
                    | gdk::ModifierType::SUPER_MASK
                    | gdk::ModifierType::META_MASK,
            );
            if k != gdk::Key::space || !plain {
                // Typing fast: the next key came before Space went up, so it was a space.
                if st.down.get() && !st.dictating.get() {
                    st.cancel_timer();
                    st.pass.set(true);
                }
                return glib::Propagation::Proceed;
            }
            if st.down.get() {
                // Key repeat while held: no row of spaces.
                return if st.pass.get() {
                    glib::Propagation::Proceed
                } else {
                    glib::Propagation::Stop
                };
            }
            if !hold_space_on() {
                return glib::Propagation::Proceed;
            }
            st.down.set(true);
            st.pass.set(false);
            st.dictating.set(false);
            let (st2, b2, dest) = (st.clone(), b.clone(), dest.clone());
            let t = glib::timeout_add_local_once(HOLD, move || {
                st2.timer.borrow_mut().take();
                if !st2.down.get() || st2.pass.get() {
                    return;
                }
                if !ready() {
                    st2.pass.set(true);
                    return;
                }
                remove_space(&dest.target);
                st2.dictating.set(true);
                b2.set_active(true);
            });
            *st.timer.borrow_mut() = Some(t);
            // A short press is a space, typed now as usual; a long one takes it back.
            glib::Propagation::Proceed
        });
    }
    {
        let (st, b) = (st.clone(), b.clone());
        keys.connect_key_released(move |_, k, _, _| {
            if k == gdk::Key::space {
                release(&st, &b);
            }
        });
    }
    widget.add_controller(keys);
    // The window or the field lost the keyboard while Space was held: stop as if let go.
    let focus = gtk::EventControllerFocus::new();
    {
        let b = b.clone();
        focus.connect_leave(move |_| release(&st, &b));
    }
    widget.add_controller(focus);
}

fn release(st: &Hold, b: &gtk::ToggleButton) {
    st.down.set(false);
    st.cancel_timer();
    if st.dictating.replace(false) && b.is_active() {
        b.set_active(false);
    }
}

/// Takes back the space a long press typed.
fn remove_space(target: &Target) {
    match target {
        Target::View(w) => {
            if let Some(v) = w.upgrade() {
                let buf = v.buffer();
                let mut end = buf.iter_at_mark(&buf.get_insert());
                let mut start = end;
                if start.backward_char() && start.char() == ' ' {
                    buf.delete(&mut start, &mut end);
                }
            }
        }
        Target::Edit(w) => {
            if let Some(e) = w.upgrade() {
                let pos = e.position();
                if pos > 0 && e.chars(pos - 1, pos) == " " {
                    e.delete_text(pos - 1, pos);
                }
            }
        }
    }
}

// ------------------------------------------------------------------------------- writing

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
    if b.root().is_none() {
        return;
    }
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
