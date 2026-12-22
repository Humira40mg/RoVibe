//! Optional local push-to-talk (docs/VOICE.md): hold the key to record, release to transcribe with
//! whisper.cpp; the text goes into the focused text field, else the current terminal (without Enter). Off unless
//! `[voice] push_to_talk = true`.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use rovibe_core::config::VoiceSettings;
use rovibe_core::voice;

use crate::dialogs::Shared;

struct State {
    rec: Option<std::process::Child>,
    busy: bool,
}

/// Installs the key handler on `window` when push-to-talk is on. `put` receives the text.
pub fn install(
    window: &impl IsA<gtk::Widget>,
    ctx: Shared,
    status: gtk::Label,
    put: Rc<dyn Fn(&str)>,
    toast: Rc<dyn Fn(&str)>,
) {
    let v: VoiceSettings = {
        let c = ctx.borrow();
        voice::following_window(&c.config.voice, &c.config.ui.language)
    };
    if !v.push_to_talk {
        status.set_visible(false);
        return;
    }
    let Some((key, mods)) = gtk::accelerator_parse(&v.key) else {
        toast(&tr!(
            "Push-to-talk: cannot read the key « {key} »",
            key = v.key
        ));
        return;
    };
    let ready = voice::check(&v);
    status.set_visible(true);
    if ready.missing.is_empty() {
        status.set_text(&format!("🎙 {}", gtk::accelerator_get_label(key, mods)));
        status.set_tooltip_text(Some(tr!(
            "Hold to dictate (local whisper.cpp); the text goes into the focused field or terminal"
        )));
    } else {
        status.set_text(tr!("🎙 not ready"));
        status.set_tooltip_text(Some(&ready.missing.join("\n")));
    }
    let wav = ctx.borrow().paths.state_dir.join("voice/push-to-talk.wav");
    let st = Rc::new(RefCell::new(State {
        rec: None,
        busy: false,
    }));
    let same_key = move |k: gdk::Key| k.to_lower() == key.to_lower();

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    {
        let (st, v, wav, status, toast) = (
            st.clone(),
            v.clone(),
            wav.clone(),
            status.clone(),
            toast.clone(),
        );
        let missing = ready.missing.clone();
        keys.connect_key_pressed(move |_, k, _, state| {
            if !same_key(k) || !state.contains(mods) {
                return glib::Propagation::Proceed;
            }
            let mut s = st.borrow_mut();
            if s.rec.is_some() || s.busy {
                return glib::Propagation::Stop; // key repeat, or still transcribing
            }
            if !missing.is_empty() {
                toast(&tr!(
                    "Push-to-talk is not ready: {v1}",
                    v1 = missing.join("; ")
                ));
                return glib::Propagation::Stop;
            }
            match voice::start(&v, &wav) {
                Ok(c) => {
                    s.rec = Some(c);
                    status.set_text(tr!("● REC"));
                    status.add_css_class("error");
                }
                Err(e) => toast(&tr!("Push-to-talk: {e}", e = format!("{:#}", e))),
            }
            glib::Propagation::Stop
        });
    }
    {
        let label = status.text().to_string();
        keys.connect_key_released(move |_, k, _, _| {
            if !same_key(k) {
                return;
            }
            let Some(child) = st.borrow_mut().rec.take() else {
                return;
            };
            st.borrow_mut().busy = true;
            status.remove_css_class("error");
            status.set_text(tr!("🎙 transcribing…"));
            let (st, v, wav, status, put, toast, label) = (
                st.clone(),
                v.clone(),
                wav.clone(),
                status.clone(),
                put.clone(),
                toast.clone(),
                label.clone(),
            );
            glib::spawn_future_local(async move {
                let r = gio::spawn_blocking(move || {
                    voice::stop(child);
                    let r = voice::transcribe(&v, &wav);
                    let _ = std::fs::remove_file(&wav);
                    r
                })
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the transcription thread stopped")));
                st.borrow_mut().busy = false;
                status.set_text(&label);
                match r {
                    Ok(t) if t.is_empty() => toast(tr!("Push-to-talk: nothing heard")),
                    Ok(t) => put(&t),
                    Err(e) => toast(&tr!(
                        "Push-to-talk: {e}",
                        e = voice::told(&e, rovibe_core::i18n::language())
                    )),
                }
            });
        });
    }
    window.add_controller(keys);
}
