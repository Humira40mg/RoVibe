//! The chat window of an employee (a click on them in the office): their conversation as messages,
//! and a box to write to them. A message to someone working waits for the end of their turn; to
//! someone with no session, it starts a conversation (not a mission).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use rovibe_core::agents::{self, Agent, ChatMessage};
use rovibe_core::games::Game;

use crate::dialogs::{AgentRequest, Shared, StartDone};
use crate::studio_page::run_rovibe;

/// Messages shown (the latest).
const SHOWN: usize = 60;

pub struct ChatArgs {
    pub slug: String,
    pub name: String,
    pub cli: String,
    pub games: Vec<Game>,
    pub start: Rc<dyn Fn(AgentRequest, StartDone)>,
    pub open_agent: Rc<dyn Fn(i64)>,
    pub toast: Rc<dyn Fn(&str)>,
}

/// The session the chat talks to: the newest of the employee's, unless it cannot be reached any more.
fn session(ctx: &Shared, slug: &str) -> Option<Agent> {
    let c = ctx.borrow();
    agents::list(&c.db, true, None)
        .ok()?
        .into_iter()
        .filter(|a| a.employee.as_deref() == Some(slug))
        .max_by_key(|a| a.id)
}

/// Whether a message can reach `a` (it runs, or Claude Code can resume it).
fn reachable(a: &Agent) -> bool {
    a.is_active() || (a.backend == "claude-bg" && a.session_id.is_some())
}

fn bubble(m: &ChatMessage) -> gtk::Widget {
    let mine = m.role == "user";
    let label = gtk::Label::new(None);
    label.set_markup(&crate::memory_page::md_to_pango(&m.text));
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_xalign(0.0);
    label.set_selectable(true);
    label.set_max_width_chars(60);
    let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
    b.add_css_class("rv-bubble");
    b.add_css_class(if mine {
        "rv-bubble-me"
    } else {
        "rv-bubble-them"
    });
    b.append(&label);
    if let Some(at) = &m.at {
        let t = gtk::Label::new(Some(at.get(11..16).unwrap_or(at)));
        t.add_css_class("caption");
        t.add_css_class("dim-label");
        t.set_xalign(if mine { 1.0 } else { 0.0 });
        b.append(&t);
    }
    b.set_halign(if mine {
        gtk::Align::End
    } else {
        gtk::Align::Start
    });
    b.set_margin_start(if mine { 60 } else { 0 });
    b.set_margin_end(if mine { 0 } else { 60 });
    b.upcast()
}

pub fn open(parent: &gtk::Widget, ctx: Shared, a: ChatArgs) {
    let a = Rc::new(a);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 8);
    list.set_margin_top(12);
    list.set_margin_bottom(12);
    list.set_margin_start(12);
    list.set_margin_end(12);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&list)
        .build();
    let status = gtk::Label::new(None);
    status.add_css_class("dim-label");
    status.add_css_class("caption");
    status.set_wrap(true);
    status.set_xalign(0.0);
    let entry = gtk::Entry::builder()
        .placeholder_text(tr!("Write to them…"))
        .hexpand(true)
        .build();
    let send = gtk::Button::from_icon_name("mail-send-symbolic");
    send.add_css_class("suggested-action");
    send.set_tooltip_text(Some(tr!("Send")));
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    bar.append(&entry);
    bar.append(&crate::dictate::button(&entry));
    bar.append(&send);
    let bottom = gtk::Box::new(gtk::Orientation::Vertical, 6);
    bottom.set_margin_top(6);
    bottom.set_margin_bottom(12);
    bottom.set_margin_start(12);
    bottom.set_margin_end(12);
    bottom.append(&status);
    bottom.append(&bar);

    let header = adw::HeaderBar::new();
    let screen = gtk::Button::with_label(tr!("Their screen"));
    screen.set_tooltip_text(Some(tr!("The CLI, live")));
    header.pack_end(&screen);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&scroll));
    view.add_bottom_bar(&bottom);
    let dialog = adw::Dialog::builder()
        .title(&a.name)
        .content_width(620)
        .content_height(640)
        .build();
    dialog.set_child(Some(&view));

    // What the list shows, to rebuild only on a change; a message just sent, until the transcript has it.
    let shown: Rc<RefCell<String>> = Rc::default();
    let pending: Rc<RefCell<Option<String>>> = Rc::default();
    let open = Rc::new(Cell::new(true));
    let refresh: Rc<dyn Fn()> = {
        let (ctx, a, list, scroll, status, shown, pending) = (
            ctx.clone(),
            a.clone(),
            list.clone(),
            scroll.clone(),
            status.clone(),
            shown.clone(),
            pending.clone(),
        );
        Rc::new(move || {
            let s = session(&ctx, &a.slug);
            let mut msgs: Vec<ChatMessage> = s
                .as_ref()
                .and_then(|s| agents::transcript_path(&ctx.borrow().paths, s.id))
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|t| agents::chat_messages(&t))
                .unwrap_or_default();
            let p = pending.borrow().clone();
            if let Some(p) = p {
                if msgs
                    .iter()
                    .rev()
                    .any(|m| m.role == "user" && m.text.trim() == p.trim())
                {
                    *pending.borrow_mut() = None;
                } else {
                    msgs.push(ChatMessage {
                        role: "user".into(),
                        text: p,
                        at: None,
                    });
                }
            }
            let state = match &s {
                Some(s) if s.state == "working" => {
                    tr!("{name} is working…", name = a.name.as_str())
                }
                Some(s) if s.state == "waiting" => s
                    .waiting_for
                    .clone()
                    .map(|w| tr!("{name} waits for you: {w}", name = a.name.as_str(), w))
                    .unwrap_or_else(|| tr!("{name} waits for you", name = a.name.as_str())),
                Some(s) if reachable(s) => String::new(),
                _ => tr!("No conversation yet: your message starts one (not a mission).",)
                    .to_string(),
            };
            let sig = format!("{state}|{}|{:?}", msgs.len(), msgs.last());
            if *shown.borrow() == sig {
                return;
            }
            *shown.borrow_mut() = sig;
            status.set_text(&state);
            status.set_visible(!state.is_empty());
            while let Some(c) = list.first_child() {
                list.remove(&c);
            }
            if msgs.is_empty() {
                let hint = if a.cli == "claude" {
                    tr!("Nothing said yet.")
                } else {
                    tr!("This CLI keeps the conversation on its screen: open it to read it.")
                };
                let l = gtk::Label::new(Some(hint));
                l.add_css_class("dim-label");
                l.set_wrap(true);
                l.set_vexpand(true);
                list.append(&l);
            }
            let from = msgs.len().saturating_sub(SHOWN);
            for m in &msgs[from..] {
                list.append(&bubble(m));
            }
            // Follow the end of the conversation.
            let adj = scroll.vadjustment();
            glib::idle_add_local_once(move || adj.set_value(adj.upper()));
        })
    };
    refresh();
    {
        let (refresh, open) = (refresh.clone(), open.clone());
        glib::timeout_add_seconds_local(2, move || {
            if !open.get() {
                return glib::ControlFlow::Break;
            }
            refresh();
            glib::ControlFlow::Continue
        });
    }
    dialog.connect_closed(move |_| open.set(false));

    {
        let (ctx, a, d) = (ctx.clone(), a.clone(), dialog.clone());
        screen.connect_clicked(
            move |_| match session(&ctx, &a.slug).filter(|s| s.is_active()) {
                Some(s) => {
                    d.close();
                    (a.open_agent)(s.id);
                }
                None => (a.toast)(tr!("No session runs: write to them to start one.")),
            },
        );
    }

    let do_send: Rc<dyn Fn()> = {
        let (ctx, a, entry, send, pending, refresh, status) = (
            ctx.clone(),
            a.clone(),
            entry.clone(),
            send.clone(),
            pending.clone(),
            refresh.clone(),
            status.clone(),
        );
        Rc::new(move || {
            let text = entry.text().trim().to_string();
            if text.is_empty() {
                return;
            }
            send.set_sensitive(false);
            entry.set_sensitive(false);
            let (entry2, send2, pending2, refresh2, status2, a2) = (
                entry.clone(),
                send.clone(),
                pending.clone(),
                refresh.clone(),
                status.clone(),
                a.clone(),
            );
            let t2 = text.clone();
            let done = move |r: Result<(), String>| {
                entry2.set_sensitive(true);
                send2.set_sensitive(true);
                match r {
                    Ok(()) => {
                        entry2.set_text("");
                        *pending2.borrow_mut() = Some(t2.clone());
                        refresh2();
                    }
                    Err(e) => {
                        status2.set_text(&e);
                        status2.set_visible(true);
                        (a2.toast)(&e);
                    }
                }
                entry2.grab_focus();
            };
            match session(&ctx, &a.slug).filter(reachable) {
                Some(s) => run_rovibe(
                    vec!["agent".into(), "send".into(), s.id.to_string(), text],
                    move |r| done(r.map(|_| ())),
                ),
                None => {
                    let Some(g) = a.games.first() else {
                        return done(Err(tr!("Add a game first.").to_string()));
                    };
                    let done = Rc::new(done);
                    (a.start)(
                        AgentRequest {
                            game: g.slug.clone(),
                            task: text,
                            name: None,
                            model: None,
                            permission_mode: None,
                            employee: Some(a.slug.clone()),
                            mission: None,
                            chat: true,
                            open: false,
                            checks: vec![],
                        },
                        Rc::new(move |r| done(r)),
                    );
                }
            }
        })
    };
    {
        let s = do_send.clone();
        entry.connect_activate(move |_| s());
    }
    send.connect_clicked(move |_| do_send());
    dialog.present(Some(parent));
    entry.grab_focus();
}
