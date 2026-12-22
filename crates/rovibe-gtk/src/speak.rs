//! Reading employees' replies aloud in the window (rovibe_core::speech): one reading at a time in the
//! whole window, the replies read by themselves waiting their turn, and the voice installed in one click.
//!
//! - [`button`]: the "listen" button of a reply (it becomes "stop" while that reply is read);
//! - [`queue`]: read after what is being read (a reply that comes while another is read);
//! - [`offer_setup`]: asks to install the voice, installs it, says how it went.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::speech::{self, Reading};

use crate::dialogs::Shared;

const LISTEN: &str = "audio-volume-high-symbolic";
const STOP: &str = "media-playback-stop-symbolic";

#[derive(Default)]
struct State {
    reading: Option<Reading>,
    /// Hears why the reading failed (a player that refuses the sound…).
    fail: Option<Fail>,
    /// The text being read (buttons of the same text show "stop").
    now: Option<String>,
    queue: VecDeque<(String, Fail)>,
    watchers: Vec<Weak<dyn Fn()>>,
    polling: bool,
}

/// Hears why something could not be read.
pub type Fail = Rc<dyn Fn(&str)>;

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// What is read now.
pub fn now() -> Option<String> {
    STATE.with(|s| s.borrow().now.clone())
}

/// Called whenever a reading starts or ends, as long as the caller keeps `f`.
pub fn watch(f: &Rc<dyn Fn()>) {
    STATE.with(|s| s.borrow_mut().watchers.push(Rc::downgrade(f)));
}

fn changed() {
    let ws: Vec<Rc<dyn Fn()>> = STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.watchers.retain(|w| w.strong_count() > 0);
        s.watchers.iter().filter_map(Weak::upgrade).collect()
    });
    for w in ws {
        w();
    }
}

fn start(ctx: &Shared, text: &str, fail: Fail) -> Result<(), String> {
    let r = {
        let c = ctx.borrow();
        speech::speak(
            &c.config.speech,
            &c.paths,
            rovibe_core::i18n::language(),
            text,
        )
        .map_err(|e| format!("{e:#}"))?
    };
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.reading = Some(r);
        s.fail = Some(fail);
        s.now = Some(text.to_string());
    });
    poll(ctx);
    changed();
    Ok(())
}

/// Watches the reading until it ends, then reads what waits.
fn poll(ctx: &Shared) {
    if STATE.with(|s| std::mem::replace(&mut s.borrow_mut().polling, true)) {
        return;
    }
    let ctx = ctx.clone();
    glib::timeout_add_local(Duration::from_millis(150), move || {
        let over = STATE.with(|s| {
            let mut s = s.borrow_mut();
            if s.reading.as_mut().is_some_and(|r| !r.is_done()) {
                return None;
            }
            let why = s.reading.take().and_then(|mut r| r.failure());
            let fail = s.fail.take();
            s.now = None;
            Some(why.zip(fail))
        });
        let Some(failed) = over else {
            return glib::ControlFlow::Continue;
        };
        // Said outside the state: the message may start another reading.
        if let Some((why, fail)) = failed {
            fail(&tr!("Could not read aloud: {why}", why));
        }
        while let Some((next, fail)) = STATE.with(|s| s.borrow_mut().queue.pop_front()) {
            match start(&ctx, &next, fail.clone()) {
                Ok(()) => return glib::ControlFlow::Continue,
                Err(e) => fail(&e),
            }
        }
        STATE.with(|s| s.borrow_mut().polling = false);
        changed();
        glib::ControlFlow::Break
    });
}

/// Reads `text` now, stopping what was read and forgetting what waited.
pub fn say(ctx: &Shared, text: &str, fail: Fail) -> Result<(), String> {
    stop();
    start(ctx, text, fail)
}

/// Reads `text` once what is read now (and what waits before it) is over.
pub fn queue(ctx: &Shared, text: &str, fail: Fail) -> Result<(), String> {
    let busy = STATE.with(|s| s.borrow().reading.is_some());
    if busy {
        STATE.with(|s| s.borrow_mut().queue.push_back((text.to_string(), fail)));
        Ok(())
    } else {
        start(ctx, text, fail)
    }
}

/// Stops reading, and forgets what waited.
pub fn stop() {
    let r = STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.queue.clear();
        s.now = None;
        s.fail = None;
        s.reading.take()
    });
    if let Some(r) = r {
        r.stop();
        changed();
    }
}

/// Whether something can read aloud now.
pub fn ready(ctx: &Shared) -> bool {
    let c = ctx.borrow();
    speech::check(&c.config.speech, &c.paths, rovibe_core::i18n::language()).ready()
}

/// The "listen" button of a reply; `fail` hears why it could not be read.
pub fn button(ctx: &Shared, text: &str, fail: Rc<dyn Fn(&str)>) -> gtk::Button {
    let b = gtk::Button::from_icon_name(LISTEN);
    b.add_css_class("flat");
    b.add_css_class("circular");
    b.add_css_class("rv-listen");
    b.set_valign(gtk::Align::Center);
    let text = Rc::new(text.to_string());
    let show: Rc<dyn Fn()> = {
        let (w, text) = (b.downgrade(), text.clone());
        Rc::new(move || {
            let Some(b) = w.upgrade() else { return };
            let on = now().as_deref() == Some(text.as_str());
            b.set_icon_name(if on { STOP } else { LISTEN });
            b.set_tooltip_text(Some(if on {
                tr!("Stop reading")
            } else {
                tr!("Listen")
            }));
        })
    };
    show();
    watch(&show);
    let ctx = ctx.clone();
    b.connect_clicked(move |b| {
        // Keeps the watcher as long as the button lives.
        let _keep = &show;
        if now().as_deref() == Some(text.as_str()) {
            stop();
            return;
        }
        if !ready(&ctx) {
            offer_setup(
                b.upcast_ref(),
                ctx.clone(),
                fail.clone(),
                Some(text.to_string()),
            );
            return;
        }
        if let Err(e) = say(&ctx, &text, fail.clone()) {
            fail(&e);
        }
    });
    b
}

/// Asks to install the voice (Piper and the voice of the window's language), installs it, then reads
/// `then` if given. `told` hears how it went.
pub fn offer_setup(
    parent: &gtk::Widget,
    ctx: Shared,
    told: Rc<dyn Fn(&str)>,
    then: Option<String>,
) {
    let c = {
        let c = ctx.borrow();
        speech::check(&c.config.speech, &c.paths, rovibe_core::i18n::language())
    };
    if !c.can_set_up || c.engine == "off" || c.engine == "command" || c.engine == "espeak" {
        told(&c.missing.first().cloned().unwrap_or_default());
        return;
    }
    let ask = adw::AlertDialog::new(
        Some(tr!("Install the voice?")),
        Some(&tr!(
            "RoVibe reads replies with Piper, a small voice that runs on this computer, without the \
             internet or the graphics card. It downloads Piper (about 200 MB) and the voice {voice} \
             (about 60 MB) once.",
            voice = c.voice.as_str()
        )),
    );
    ask.add_response("cancel", tr!("Cancel"));
    ask.add_response("install", tr!("Install"));
    ask.set_response_appearance("install", adw::ResponseAppearance::Suggested);
    ask.set_default_response(Some("install"));
    ask.connect_response(None, move |_, r| {
        if r == "install" {
            install(ctx.clone(), told.clone(), then.clone());
        }
    });
    ask.present(Some(parent));
}

/// Installs the voice away from the window's thread; `told` hears each step, then the outcome.
pub fn install(ctx: Shared, told: Rc<dyn Fn(&str)>, then: Option<String>) {
    let (s, paths) = {
        let c = ctx.borrow();
        (c.config.speech.clone(), c.paths.clone())
    };
    let lang = rovibe_core::i18n::language();
    let step = Arc::new(Mutex::new(String::new()));
    told(tr!("Installing the voice…"));
    {
        let (step, told) = (step.clone(), told.clone());
        glib::timeout_add_local(Duration::from_millis(300), move || {
            let mut m = step.lock().unwrap_or_else(|e| e.into_inner());
            if m.as_str() == "done" {
                return glib::ControlFlow::Break;
            }
            if !m.is_empty() {
                told(&speech_step(&m));
                m.clear();
            }
            glib::ControlFlow::Continue
        });
    }
    glib::spawn_future_local(async move {
        let st = step.clone();
        let r = gio::spawn_blocking(move || {
            speech::setup(&s, &paths, lang, None, |m| {
                *st.lock().unwrap_or_else(|e| e.into_inner()) = m.to_string();
            })
            .map_err(|e| format!("{e:#}"))
        })
        .await
        .unwrap_or_else(|_| Err("the installation stopped".into()));
        *step.lock().unwrap_or_else(|e| e.into_inner()) = "done".into();
        match r {
            Ok(_) => {
                told(tr!("The voice is installed."));
                if let Some(t) = then
                    && let Err(e) = say(&ctx, &t, told.clone())
                {
                    told(&e);
                }
            }
            Err(e) => told(&tr!("The voice could not be installed: {e}", e)),
        }
    });
}

/// A step of `speech::setup` (English, from the core) in the window's language.
fn speech_step(m: &str) -> String {
    if m.starts_with("Creating") {
        tr!("Preparing Piper…").to_string()
    } else if m.starts_with("Installing") {
        tr!("Installing Piper (about 200 MB)…").to_string()
    } else if m.starts_with("Downloading") {
        tr!("Downloading the voice (about 60 MB)…").to_string()
    } else {
        m.to_string()
    }
}
