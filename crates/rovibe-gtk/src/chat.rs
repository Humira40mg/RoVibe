//! The chat window of an employee (a click on them in the office): their conversation as messages,
//! and a box to write to them. A message to someone working waits for the end of their turn; to
//! someone with no session, it starts a conversation (not a mission).
//!
//! The box grows with the text, up to [`BOX_MAX`] (Enter sends, Shift+Enter goes to the next line). Pictures
//! and files go with a message: pasted (Ctrl+V), dropped on the window or picked with the + button. They are
//! copied for the agent (rovibe_core::attachments) and shown in the conversation.
//!
//! The video editor has one conversation per game (`per_game`): once they worked for another game, the next
//! message starts a fresh one. What they keep is in their lessons and in the memory of each game.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use rovibe_core::agents::{self, Agent, ChatMessage};
use rovibe_core::attachments;
use rovibe_core::games::Game;

use crate::dialogs::{AgentRequest, Shared, StartDone};
use crate::studio_page::run_rovibe;

/// Messages shown (the latest).
const SHOWN: usize = 60;
/// Highest the writing box grows, in pixels (about ten lines); past it, it scrolls.
const BOX_MAX: i32 = 240;
/// Size of the pictures in the conversation and of those waiting to go.
const SHOT: u32 = 260;
const CHIP: u32 = 64;

/// Pictures already decoded, by file: the list is rebuilt at each new message.
type Thumbs = Rc<RefCell<HashMap<(PathBuf, u32), Option<gdk::Texture>>>>;

fn thumb(cache: &Thumbs, p: &Path, max: u32) -> Option<gdk::Texture> {
    cache
        .borrow_mut()
        .entry((p.to_path_buf(), max))
        .or_insert_with(|| {
            attachments::is_image(p)
                .then(|| crate::assets_page::load_texture(p, max, max))
                .flatten()
        })
        .clone()
}

/// The name a file had before it was copied (the copy starts with the time it was given).
fn shown_name(p: &Path) -> String {
    let n = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut parts = n.splitn(3, '-');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(d), Some(t), Some(rest))
            if d.len() == 8
                && t.len() == 6
                && d.bytes().chain(t.bytes()).all(|b| b.is_ascii_digit()) =>
        {
            // `<stamp>-<n>-name` when two files of the same name came in the same second.
            match rest.split_once('-') {
                Some((k, name)) if k.bytes().all(|b| b.is_ascii_digit()) => name.to_string(),
                _ => rest.to_string(),
            }
        }
        _ => n,
    }
}

/// Opens the file with the computer's app for it.
fn launch(p: &Path, from: &impl IsA<gtk::Widget>) {
    let win = from.root().and_downcast::<gtk::Window>();
    gtk::FileLauncher::new(Some(&gio::File::for_path(p))).launch(
        win.as_ref(),
        gio::Cancellable::NONE,
        |_| {},
    );
}

/// A file of a message: its picture, or its icon and name; a click opens it.
fn file_widget(p: &Path, cache: &Thumbs, max: u32) -> gtk::Widget {
    let b = gtk::Button::new();
    b.add_css_class("flat");
    b.add_css_class("rv-attached");
    b.set_tooltip_text(Some(&p.to_string_lossy()));
    if let Some(t) = thumb(cache, p, max) {
        let pic = gtk::Picture::for_paintable(&t);
        pic.set_can_shrink(true);
        pic.set_content_fit(gtk::ContentFit::Contain);
        pic.set_size_request(t.width().min(max as i32), t.height().min(max as i32));
        b.set_child(Some(&pic));
    } else {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.append(&gtk::Image::from_icon_name(if p.exists() {
            "text-x-generic-symbolic"
        } else {
            "action-unavailable-symbolic"
        }));
        let l = gtk::Label::new(Some(&shown_name(p)));
        l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        l.set_max_width_chars(28);
        row.append(&l);
        b.set_child(Some(&row));
    }
    let p = p.to_path_buf();
    b.connect_clicked(move |b| launch(&p, b));
    b.upcast()
}

pub struct ChatArgs {
    pub slug: String,
    pub name: String,
    pub cli: String,
    pub games: Vec<Game>,
    /// The game shown in the window: what a new conversation is about.
    pub game: Option<String>,
    /// Their conversation is about one game, and is not carried over to another (the video editor).
    pub per_game: bool,
    pub start: Rc<dyn Fn(AgentRequest, StartDone)>,
    pub open_agent: Rc<dyn Fn(i64)>,
    pub toast: Rc<dyn Fn(&str)>,
    /// Resolves the conversation when they wait for you (they go on their coffee break).
    pub resolve: Rc<dyn Fn()>,
    /// Their last answer has just been seen here for the first time.
    pub seen: Rc<dyn Fn()>,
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

/// The session a chat about `game` goes on with: their newest, when it is about that game.
fn session_on(ctx: &Shared, slug: &str, game: Option<&str>) -> Option<Agent> {
    session(ctx, slug).filter(|s| game.is_none() || s.game.as_deref() == game)
}

/// Whether a message can reach `a` (it runs, or Claude Code can resume it).
fn reachable(a: &Agent) -> bool {
    a.is_active() || (a.backend == "claude-bg" && a.session_id.is_some())
}

/// A message; `listen` (the button that reads it aloud) goes on its last line.
fn bubble(m: &ChatMessage, cache: &Thumbs, listen: Option<gtk::Button>) -> gtk::Widget {
    // What the employee and a colleague wrote to each other sits on the side of the one who wrote it.
    let mine = matches!(m.role.as_str(), "user" | "colleague");
    let (text, files) = attachments::split(&m.text);
    let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
    b.add_css_class("rv-bubble");
    b.add_css_class(match (&m.colleague, mine) {
        (Some(_), _) => "rv-bubble-colleague",
        (None, true) => "rv-bubble-me",
        (None, false) => "rv-bubble-them",
    });
    if let Some(c) = &m.colleague {
        let l = gtk::Label::new(Some(&if mine {
            tr!("{name}, their colleague", name = c.as_str())
        } else {
            tr!("To {name}, their colleague", name = c.as_str())
        }));
        l.add_css_class("caption-heading");
        l.set_xalign(0.0);
        b.append(&l);
    }
    if !text.is_empty() {
        b.append(&crate::markdown::view(&text));
    }
    if !files.is_empty() {
        for f in &files {
            let w = file_widget(f, cache, SHOT);
            w.set_halign(if mine {
                gtk::Align::End
            } else {
                gtk::Align::Start
            });
            b.append(&w);
        }
    }
    let foot = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    if let Some(at) = &m.at {
        let t = gtk::Label::new(Some(at.get(11..16).unwrap_or(at)));
        t.add_css_class("caption");
        t.add_css_class("dim-label");
        t.set_xalign(if mine { 1.0 } else { 0.0 });
        t.set_hexpand(mine);
        foot.append(&t);
    }
    if let Some(l) = listen {
        foot.append(&l);
    }
    if !mine && !text.is_empty() {
        // The whole message as it was written (a selection stops at a table or a code block).
        foot.append(&crate::markdown::copy_button(&text));
    }
    if foot.first_child().is_some() {
        b.append(&foot);
    }
    b.set_halign(if mine {
        gtk::Align::End
    } else {
        gtk::Align::Start
    });
    b.set_margin_start(if mine { 80 } else { 0 });
    b.set_margin_end(if mine { 0 } else { 80 });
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
    let view = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .left_margin(12)
        .right_margin(12)
        .accepts_tab(false)
        .hexpand(true)
        .build();
    view.update_property(&[gtk::accessible::Property::Label(tr!("Write to them…"))]);
    // One line when empty; it grows with the text up to BOX_MAX, then scrolls. The height follows the
    // height of the laid out text (a text view's own natural height lags behind its text).
    let text_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::External)
        .max_content_height(BOX_MAX)
        .hexpand(true)
        .child(&view)
        .build();
    {
        // After each change, once the text view has laid out the text (it does so before idle callbacks).
        let fit = {
            let (sc, v) = (text_scroll.downgrade(), view.downgrade());
            move || {
                let (sc, v) = (sc.clone(), v.clone());
                glib::idle_add_local_once(move || {
                    let (Some(sc), Some(v)) = (sc.upgrade(), v.upgrade()) else {
                        return;
                    };
                    let end = v.iter_location(&v.buffer().end_iter());
                    let h = (end.y() + end.height()).clamp(20, BOX_MAX);
                    if sc.min_content_height() != h {
                        sc.set_min_content_height(h);
                    }
                    // A scroll bar only once the box is full (an automatic one makes even one line
                    // as tall as the bar's smallest size).
                    sc.set_vscrollbar_policy(if h >= BOX_MAX {
                        gtk::PolicyType::Automatic
                    } else {
                        gtk::PolicyType::External
                    });
                });
            }
        };
        let f = fit.clone();
        view.buffer().connect_changed(move |_| f());
        // The width changed (the window was resized): the lines wrap elsewhere.
        text_scroll
            .vadjustment()
            .connect_upper_notify(move |_| fit());
        // While the box grows, the text view scrolls to the cursor before the box has its new height:
        // as long as all the text fits, it stays at the top.
        let top = {
            let sc = text_scroll.downgrade();
            move |adj: &gtk::Adjustment| {
                if adj.value() > 0.0
                    && sc
                        .upgrade()
                        .is_some_and(|sc| sc.vscrollbar_policy() == gtk::PolicyType::External)
                {
                    adj.set_value(0.0);
                }
            }
        };
        let adj = text_scroll.vadjustment();
        adj.connect_value_changed(top.clone());
        adj.connect_page_size_notify(top);
    }
    // Room above and below the text outside the scrolled part: the first and last lines are never cut.
    text_scroll.set_margin_top(9);
    text_scroll.set_margin_bottom(9);
    let placeholder = gtk::Label::new(Some(tr!("Write to them…")));
    placeholder.add_css_class("dim-label");
    placeholder.set_can_target(false);
    placeholder.set_halign(gtk::Align::Start);
    placeholder.set_valign(gtk::Align::Start);
    placeholder.set_margin_start(12);
    placeholder.set_margin_top(9);
    let typed = gtk::Overlay::new();
    typed.set_child(Some(&text_scroll));
    typed.add_overlay(&placeholder);
    typed.add_css_class("rv-compose");
    typed.set_hexpand(true);
    {
        let p = placeholder.clone();
        view.buffer()
            .connect_changed(move |b| p.set_visible(b.char_count() == 0));
    }
    let add = gtk::Button::from_icon_name("list-add-symbolic");
    add.add_css_class("circular");
    add.set_valign(gtk::Align::End);
    add.set_tooltip_text(Some(tr!(
        "Give pictures or files (you can also paste them with Ctrl+V or drop them here)"
    )));
    add.update_property(&[gtk::accessible::Property::Label(tr!("Give files"))]);
    let send = gtk::Button::from_icon_name("mail-send-symbolic");
    send.add_css_class("suggested-action");
    send.add_css_class("circular");
    send.set_valign(gtk::Align::End);
    send.set_tooltip_text(Some(tr!("Send (Enter; Shift+Enter: new line)")));
    let mic = crate::dictate::view_button(&view, None);
    mic.set_valign(gtk::Align::End);
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    bar.append(&add);
    bar.append(&typed);
    bar.append(&mic);
    bar.append(&send);
    // The files that go with the next message.
    let given = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let given_row = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .child(&given)
        .visible(false)
        .build();
    let bottom = gtk::Box::new(gtk::Orientation::Vertical, 6);
    bottom.set_margin_top(6);
    bottom.set_margin_bottom(12);
    bottom.set_margin_start(12);
    bottom.set_margin_end(12);
    bottom.append(&status);
    bottom.append(&given_row);
    bottom.append(&bar);

    let header = adw::HeaderBar::new();
    let screen = gtk::Button::with_label(tr!("Their screen"));
    screen.set_tooltip_text(Some(tr!("The CLI, live")));
    header.pack_end(&screen);
    // Their new replies read aloud while this window is open (kept in [speech] auto_read).
    let aloud = gtk::ToggleButton::builder()
        .icon_name("audio-volume-high-symbolic")
        .active(ctx.borrow().config.speech.auto_read)
        .tooltip_text(tr!("Read their replies aloud"))
        .build();
    aloud.update_property(&[gtk::accessible::Property::Label(tr!(
        "Read their replies aloud"
    ))]);
    header.pack_end(&aloud);
    // Shown while they wait for you: nothing more to say, they go on their coffee break.
    let resolve = gtk::Button::with_label(tr!("Resolve"));
    resolve.set_tooltip_text(Some(rovibe_core::i18n::tr(crate::team_page::RESOLVE_TIP)));
    resolve.set_visible(false);
    header.pack_start(&resolve);
    // The game this conversation is about, for someone who has one per game: the one of the session that runs,
    // else the one shown in the window.
    let about = Rc::new(Cell::new(0usize));
    let of_game: Rc<dyn Fn() -> Option<String>> = {
        let (a, about) = (a.clone(), about.clone());
        Rc::new(move || {
            a.per_game
                .then(|| a.games.get(about.get()).map(|g| g.slug.clone()))
                .flatten()
        })
    };
    let pick_game =
        gtk::DropDown::from_strings(&a.games.iter().map(|g| g.name.as_str()).collect::<Vec<_>>());
    if a.per_game {
        let at = |slug: Option<&str>| a.games.iter().position(|g| Some(g.slug.as_str()) == slug);
        let running = session(&ctx, &a.slug).filter(|s| s.is_active());
        let i = at(running.as_ref().and_then(|s| s.game.as_deref()))
            .or_else(|| at(a.game.as_deref()))
            .unwrap_or(0);
        about.set(i);
        pick_game.set_selected(i as u32);
        pick_game.set_tooltip_text(Some(tr!(
            "The game you talk about: each game has its own conversation"
        )));
        pick_game.set_visible(a.games.len() > 1);
        header.pack_start(&pick_game);
    }
    let page = adw::ToolbarView::new();
    page.add_top_bar(&header);
    page.set_content(Some(&scroll));
    page.add_bottom_bar(&bottom);
    let dialog = adw::Dialog::builder()
        .title(&a.name)
        .content_width(920)
        .content_height(860)
        .build();
    dialog.set_child(Some(&page));

    // What the list shows, to rebuild only on a change; a message just sent, until the transcript has it.
    let shown: Rc<RefCell<String>> = Rc::default();
    let pending: Rc<RefCell<Option<String>>> = Rc::default();
    let thumbs: Thumbs = Rc::default();
    let open = Rc::new(Cell::new(true));
    // Their last reply already there or already read (None until the first look: what was said before
    // the window opened is not read).
    let heard: Rc<RefCell<Option<String>>> = Rc::default();
    let fail: Rc<dyn Fn(&str)> = {
        let t = a.toast.clone();
        Rc::new(move |m: &str| t(m))
    };
    let refresh: Rc<dyn Fn()> = {
        let resolve = resolve.clone();
        let (ctx, a, of_game, list, scroll, status, shown, pending, thumbs, heard, aloud, fail) = (
            ctx.clone(),
            a.clone(),
            of_game.clone(),
            list.clone(),
            scroll.clone(),
            status.clone(),
            shown.clone(),
            pending.clone(),
            thumbs.clone(),
            heard.clone(),
            aloud.clone(),
            fail.clone(),
        );
        Rc::new(move || {
            let game = of_game();
            let s = session_on(&ctx, &a.slug, game.as_deref());
            // Busy for another game: they answer about this one afterwards.
            let elsewhere = s
                .is_none()
                .then(|| session(&ctx, &a.slug).filter(|s| s.is_active()))
                .flatten()
                .and_then(|s| s.game);
            let mut msgs: Vec<ChatMessage> = s
                .as_ref()
                .and_then(|s| agents::transcript_path(&ctx.borrow().paths, s.id))
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|t| agents::chat_messages(&t))
                .unwrap_or_default();
            if let Some(s) = &s {
                let c = ctx.borrow();
                let env = s
                    .game
                    .as_deref()
                    .and_then(|g| rovibe_core::games::get(&c.db, g).ok())
                    .and_then(|g| c.config.environment(&g.environment));
                if let Some(env) = env {
                    msgs = rovibe_core::teamtalk::conversation(&c.db, env, s, msgs);
                }
            }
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
                        colleague: None,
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
                None if elsewhere.is_some() => tr!(
                    "{name} is busy with {game}: write once they are done, or stop them first.",
                    name = a.name.as_str(),
                    game = elsewhere
                        .as_deref()
                        .and_then(|e| a.games.iter().find(|g| g.slug == e))
                        .map(|g| g.name.as_str())
                        .or(elsewhere.as_deref())
                        .unwrap_or_default()
                ),
                _ => tr!("No conversation yet: your message starts one (not a mission).",)
                    .to_string(),
            };
            // A reply is read once their turn is over: the last one, not each step on the way.
            let working = s.as_ref().is_some_and(|s| s.state == "working");
            let last_reply = msgs
                .last()
                .filter(|m| m.role == "assistant")
                .map(|m| m.text.clone());
            let first_look = heard.borrow().is_none();
            if first_look {
                *heard.borrow_mut() = Some(last_reply.clone().unwrap_or_default());
            } else if !working
                && let Some(r) = last_reply
                && heard.borrow().as_deref() != Some(r.as_str())
            {
                *heard.borrow_mut() = Some(r.clone());
                if aloud.is_active()
                    && let Err(e) = crate::speak::queue(&ctx, &r, fail.clone())
                {
                    fail(&e);
                }
            }
            if let Some(s) = s.as_ref().filter(|s| !s.is_active()) {
                let new = agents::mark_seen(&ctx.borrow().paths, s.id, true);
                if new {
                    (a.seen)();
                }
            }
            let waits = s.as_ref().is_some_and(|s| s.state == "waiting");
            if resolve.is_visible() != waits {
                resolve.set_visible(waits);
                resolve.set_sensitive(true);
            }
            let sig = format!("{game:?}|{state}|{}|{:?}", msgs.len(), msgs.last());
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
                let listen = (m.role == "assistant"
                    && !rovibe_core::speech::spoken_text(&m.text).is_empty())
                .then(|| crate::speak::button(&ctx, &m.text, fail.clone()));
                list.append(&bubble(m, &thumbs, listen));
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
    if a.per_game {
        let (about, pending, heard, refresh) = (
            about.clone(),
            pending.clone(),
            heard.clone(),
            refresh.clone(),
        );
        pick_game.connect_selected_notify(move |d| {
            about.set(d.selected() as usize);
            *pending.borrow_mut() = None;
            *heard.borrow_mut() = None;
            refresh();
        });
    }
    dialog.connect_closed(move |_| {
        open.set(false);
        crate::speak::stop();
    });
    {
        let (ctx, fail) = (ctx.clone(), fail.clone());
        aloud.connect_toggled(move |t| {
            let on = t.is_active();
            if !on {
                crate::speak::stop();
            }
            let r = {
                let mut c = ctx.borrow_mut();
                c.config.speech.auto_read = on;
                c.save_config()
            };
            if let Err(e) = r {
                fail(&format!("{e:#}"));
            }
            if on && !crate::speak::ready(&ctx) {
                crate::speak::offer_setup(t.upcast_ref(), ctx.clone(), fail.clone(), None);
            }
        });
    }

    {
        let (ctx, a, d, of_game) = (ctx.clone(), a.clone(), dialog.clone(), of_game.clone());
        screen.connect_clicked(move |_| {
            match session_on(&ctx, &a.slug, of_game().as_deref()).filter(|s| s.is_active()) {
                Some(s) => {
                    d.close();
                    (a.open_agent)(s.id);
                }
                None => (a.toast)(tr!("No session runs: write to them to start one.")),
            }
        });
    }

    // The files given for the next message, as copied, in the order they came.
    let files: Rc<RefCell<Vec<PathBuf>>> = Rc::default();
    let show_given: Rc<dyn Fn()> = {
        let (files, given, thumbs) = (files.clone(), given_row.clone(), thumbs.clone());
        Rc::new(move || show_chips(&given, &files, &thumbs))
    };
    // Copies files for the employee (away from the window's thread: a video takes a while).
    let take_paths: Rc<dyn Fn(Vec<PathBuf>)> = {
        let (ctx, a, files, show_given, status) = (
            ctx.clone(),
            a.clone(),
            files.clone(),
            show_given.clone(),
            status.clone(),
        );
        Rc::new(move |srcs: Vec<PathBuf>| {
            let paths = ctx.borrow().paths.clone();
            let slug = a.slug.clone();
            let (files, show_given, status, a) =
                (files.clone(), show_given.clone(), status.clone(), a.clone());
            status.set_text(tr!("Copying the files…"));
            status.set_visible(true);
            glib::spawn_future_local(async move {
                let copied = gio::spawn_blocking(move || {
                    srcs.iter()
                        .map(|s| {
                            attachments::store_copy(&paths, &slug, s).map_err(|e| format!("{e:#}"))
                        })
                        .collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();
                status.set_visible(false);
                for r in copied {
                    match r {
                        Ok(p) => files.borrow_mut().push(p),
                        Err(e) => (a.toast)(&e),
                    }
                }
                show_given();
            });
        })
    };
    let take_picture: Rc<dyn Fn(gdk::Texture)> = {
        let (ctx, a, files, show_given) =
            (ctx.clone(), a.clone(), files.clone(), show_given.clone());
        Rc::new(move |t: gdk::Texture| {
            let paths = ctx.borrow().paths.clone();
            match attachments::store_bytes(&paths, &a.slug, "picture.png", &t.save_to_png_bytes()) {
                Ok(p) => {
                    files.borrow_mut().push(p);
                    show_given();
                }
                Err(e) => (a.toast)(&format!("{e:#}")),
            }
        })
    };

    // Ctrl+V: files copied in the file manager, or a picture (a screenshot, "Copy image"); text pastes
    // as usual.
    {
        let (take_paths, take_picture) = (take_paths.clone(), take_picture.clone());
        view.connect_paste_clipboard(move |v| {
            let cb = v.clipboard();
            let formats = cb.formats().union_deserialize_types();
            let text = [
                "text/plain;charset=utf-8",
                "text/plain",
                "UTF8_STRING",
                "STRING",
            ]
            .iter()
            .any(|m| formats.contain_mime_type(m));
            if formats.contains_type(gdk::FileList::static_type()) {
                v.stop_signal_emission_by_name("paste-clipboard");
                let (v, take_paths) = (v.clone(), take_paths.clone());
                glib::spawn_future_local(async move {
                    let local: Vec<PathBuf> = cb
                        .read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT)
                        .await
                        .ok()
                        .and_then(|val| val.get::<gdk::FileList>().ok())
                        .map(|l| l.files().iter().filter_map(|f| f.path()).collect())
                        .unwrap_or_default();
                    if !local.is_empty() {
                        take_paths(local);
                    } else if let Ok(Some(t)) = cb.read_text_future().await {
                        // Links (not files on this computer): they are text.
                        let b = v.buffer();
                        b.delete_selection(true, true);
                        b.insert_at_cursor(&t);
                    }
                });
            } else if !text && formats.contains_type(gdk::Texture::static_type()) {
                v.stop_signal_emission_by_name("paste-clipboard");
                let take_picture = take_picture.clone();
                glib::spawn_future_local(async move {
                    if let Ok(Some(t)) = cb.read_texture_future().await {
                        take_picture(t);
                    }
                });
            }
        });
    }
    // Files dropped on the window.
    {
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let take_paths = take_paths.clone();
        drop.connect_drop(move |_, val, _, _| {
            let Ok(l) = val.get::<gdk::FileList>() else {
                return false;
            };
            let local: Vec<PathBuf> = l.files().iter().filter_map(|f| f.path()).collect();
            if local.is_empty() {
                return false;
            }
            take_paths(local);
            true
        });
        page.add_controller(drop);
    }
    {
        let take_paths = take_paths.clone();
        add.connect_clicked(move |b| {
            let d = gtk::FileDialog::builder()
                .title(tr!("Give files"))
                .modal(true)
                .build();
            let win = b.root().and_downcast::<gtk::Window>();
            let take_paths = take_paths.clone();
            d.open_multiple(win.as_ref(), gio::Cancellable::NONE, move |r| {
                let Ok(list) = r else { return };
                let paths: Vec<PathBuf> = (0..list.n_items())
                    .filter_map(|i| list.item(i).and_downcast::<gio::File>())
                    .filter_map(|f| f.path())
                    .collect();
                if !paths.is_empty() {
                    take_paths(paths);
                }
            });
        });
    }

    let do_send: Rc<dyn Fn()> = {
        let (ctx, a, of_game, view, send, add, pending, refresh, status, files, show_given) = (
            ctx.clone(),
            a.clone(),
            of_game.clone(),
            view.clone(),
            send.clone(),
            add.clone(),
            pending.clone(),
            refresh.clone(),
            status.clone(),
            files.clone(),
            show_given.clone(),
        );
        Rc::new(move || {
            let buffer = view.buffer();
            let written = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            let text = attachments::compose(&written, &files.borrow());
            if text.is_empty() {
                return;
            }
            for w in [
                send.upcast_ref::<gtk::Widget>(),
                add.upcast_ref(),
                view.upcast_ref(),
            ] {
                w.set_sensitive(false);
            }
            let (view2, send2, add2, pending2, refresh2, status2, a2, files2, show_given2) = (
                view.clone(),
                send.clone(),
                add.clone(),
                pending.clone(),
                refresh.clone(),
                status.clone(),
                a.clone(),
                files.clone(),
                show_given.clone(),
            );
            let t2 = text.clone();
            let done = move |r: Result<(), String>| {
                for w in [
                    send2.upcast_ref::<gtk::Widget>(),
                    add2.upcast_ref(),
                    view2.upcast_ref(),
                ] {
                    w.set_sensitive(true);
                }
                match r {
                    Ok(()) => {
                        view2.buffer().set_text("");
                        // Sent: the copies stay, the conversation shows them.
                        files2.borrow_mut().clear();
                        show_given2();
                        *pending2.borrow_mut() = Some(t2.clone());
                        refresh2();
                    }
                    Err(e) => {
                        status2.set_text(&e);
                        status2.set_visible(true);
                        (a2.toast)(&e);
                    }
                }
                view2.grab_focus();
            };
            let game = of_game();
            match session_on(&ctx, &a.slug, game.as_deref()).filter(reachable) {
                Some(s) => run_rovibe(
                    vec!["agent".into(), "send".into(), s.id.to_string(), text],
                    move |r| done(r.map(|_| ())),
                ),
                None => {
                    // The game picked here, else the one shown in the window when they work on it.
                    let on = game.or_else(|| a.game.clone());
                    let on = a.games.iter().find(|g| Some(&g.slug) == on.as_ref());
                    let Some(g) = on.or(a.games.first()) else {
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
    // Enter sends; Shift+Enter goes to the next line.
    {
        let s = do_send.clone();
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, mods| {
            if matches!(
                key,
                gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter
            ) && !mods.contains(gdk::ModifierType::SHIFT_MASK)
            {
                s();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        view.add_controller(keys);
    }
    send.connect_clicked(move |_| do_send());
    {
        let a = a.clone();
        resolve.connect_clicked(move |b| {
            b.set_sensitive(false);
            (a.resolve)();
        });
    }
    dialog.present(Some(parent));
    view.grab_focus();
}

/// The files waiting to go, each with a button to take it back (its copy is deleted).
fn show_chips(row: &gtk::ScrolledWindow, files: &Rc<RefCell<Vec<PathBuf>>>, cache: &Thumbs) {
    let given = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    for p in files.borrow().iter() {
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        b.add_css_class("rv-chip");
        b.append(&file_widget(p, cache, CHIP));
        let x = gtk::Button::from_icon_name("window-close-symbolic");
        x.add_css_class("flat");
        x.add_css_class("circular");
        x.set_valign(gtk::Align::Center);
        x.set_tooltip_text(Some(tr!("Don't give it")));
        let (p, files, row, cache) = (p.clone(), files.clone(), row.clone(), cache.clone());
        x.connect_clicked(move |_| {
            files.borrow_mut().retain(|f| f != &p);
            let _ = std::fs::remove_file(&p);
            cache.borrow_mut().retain(|(f, _), _| f != &p);
            show_chips(&row, &files, &cache);
        });
        b.append(&x);
        given.append(&b);
    }
    row.set_child(Some(&given));
    row.set_visible(!files.borrow().is_empty());
}
