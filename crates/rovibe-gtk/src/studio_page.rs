//! "Studio & locks" page: who holds Studio and the GPU, how many may hold each at once, the queue,
//! opening the selected game in Studio, and the recent lock/Studio events. Actions that talk to Studio run the `rovibe` command in the
//! background (the window never links the MCP client), so the UI never blocks.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::locks::{self, Resource};
use rovibe_core::util::now;
use rovibe_core::{Ctx, games, journal};

/// What a button asks the window to do.
#[derive(Debug, Clone)]
pub enum StudioAction {
    Take(Resource),
    Release(Resource),
    /// Free another holder's lock: the lock as shown (its owner and label).
    Break(Box<locks::Lock>),
    Open(&'static str),
    /// How many may hold the resource at once.
    SetHolders(Resource, u32),
}

pub struct StudioPage {
    pub root: gtk::Widget,
    on: Rc<dyn Fn(StudioAction)>,
    locks: gtk::ListBox,
    /// "At once" spin rows (Studio, GPU), kept across refreshes; `quiet` while refresh sets them.
    at_once: [adw::SpinRow; 2],
    quiet: Rc<Cell<bool>>,
    queue: gtk::ListBox,
    open_title: gtk::Label,
    open_buttons: gtk::Box,
    recent: gtk::ListBox,
}

fn clear(l: &gtk::ListBox) {
    while let Some(r) = l.row_at_index(0) {
        l.remove(&r);
    }
}

fn boxed() -> gtk::ListBox {
    let l = gtk::ListBox::new();
    l.add_css_class("boxed-list");
    l.set_selection_mode(gtk::SelectionMode::None);
    l
}

fn heading(text: &str) -> gtk::Label {
    let h = gtk::Label::new(Some(text));
    h.add_css_class("heading");
    h.set_xalign(0.0);
    h.set_margin_top(18);
    h.set_margin_bottom(6);
    h
}

pub fn mins_left(t: i64) -> String {
    let d = t - now();
    if d <= 0 {
        "expired".into()
    } else if d < 60 {
        tr!("{d} s left", d)
    } else {
        tr!("{v1} min left", v1 = (d + 59) / 60)
    }
}

fn clock(t: i64) -> String {
    // Local time of day, through GLib (the core only knows UTC).
    glib::DateTime::from_unix_local(t)
        .and_then(|d| d.format("%H:%M"))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

impl StudioPage {
    pub fn new(on: Rc<dyn Fn(StudioAction)>) -> StudioPage {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.set_margin_top(12);
        content.set_margin_bottom(24);
        content.set_margin_start(12);
        content.set_margin_end(12);

        let locks = boxed();
        content.append(&heading(tr!("Locks")));
        content.append(&locks);

        content.append(&heading(tr!("How many at once")));
        let at_once_box = boxed();
        let quiet = Rc::new(Cell::new(false));
        let at_once = [Resource::Studio, Resource::Gpu].map(|res| {
            let row = holders_row(res, 1);
            let on = on.clone();
            let quiet = quiet.clone();
            row.connect_value_notify(move |r| {
                if !quiet.get() {
                    on(StudioAction::SetHolders(res, r.value() as u32));
                }
            });
            at_once_box.append(&row);
            row
        });
        content.append(&at_once_box);

        let queue = boxed();
        content.append(&heading(tr!("Waiting")));
        content.append(&queue);

        content.append(&heading(tr!("Open in Studio")));
        let open_box = boxed();
        let row = adw::ActionRow::new();
        let open_title = gtk::Label::new(None);
        open_title.set_xalign(0.0);
        open_title.set_wrap(true);
        row.add_prefix(&open_title);
        let open_buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        open_buttons.set_valign(gtk::Align::Center);
        for (label, target, tip) in [
            (tr!("World"), "world", tr!("The game's world file")),
            (
                tr!("Scratch copy"),
                "scratch",
                tr!("A throwaway copy of the world, for tests"),
            ),
            (
                tr!("Cloud place"),
                "cloud",
                tr!("The place on Roblox (needs its ids)"),
            ),
        ] {
            let b = gtk::Button::with_label(label);
            b.set_tooltip_text(Some(tip));
            let on = on.clone();
            b.connect_clicked(move |_| on(StudioAction::Open(target)));
            open_buttons.append(&b);
        }
        row.add_suffix(&open_buttons);
        open_box.append(&row);
        content.append(&open_box);
        let hint = gtk::Label::new(Some(tr!(
            "Opening takes the studio lock as you if it is free. What was open is saved first, never published."
        )));
        hint.add_css_class("dim-label");
        hint.set_xalign(0.0);
        hint.set_wrap(true);
        hint.set_margin_top(6);
        content.append(&hint);

        let recent = boxed();
        content.append(&heading(tr!("Recent")));
        content.append(&recent);

        let clamp = adw::Clamp::builder()
            .maximum_size(900)
            .child(&content)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&clamp)
            .build();

        StudioPage {
            root: scroll.upcast(),
            on,
            locks,
            at_once,
            quiet,
            queue,
            open_title,
            open_buttons,
            recent,
        }
    }

    fn button(&self, label: &str, action: StudioAction, css: Option<&str>) -> gtk::Button {
        let b = gtk::Button::with_label(label);
        b.set_valign(gtk::Align::Center);
        if let Some(c) = css {
            b.add_css_class(c);
        }
        let on = self.on.clone();
        b.connect_clicked(move |_| on(action.clone()));
        b
    }

    /// Rebuilds the page from the database. `me` is the window's own process (its locks are "yours").
    pub fn refresh(&self, ctx: &Ctx, selected_game: Option<&str>, me: u32) {
        let Ok(st) = locks::status(&ctx.db) else {
            return;
        };
        let allowed = Resource::ALL.map(|r| ctx.lock_holders(r));
        self.quiet.set(true);
        for (row, n) in self.at_once.iter().zip(allowed) {
            if row.value() as usize != n {
                row.set_value(n as f64);
            }
        }
        self.quiet.set(false);
        let game_name = |id: Option<i64>| -> Option<String> {
            id.and_then(|i| games::get(&ctx.db, &i.to_string()).ok())
                .map(|g| g.name)
        };

        clear(&self.locks);
        for (res, n) in Resource::ALL.into_iter().zip(allowed) {
            let title = match res {
                Resource::Studio => tr!("Roblox Studio"),
                Resource::Gpu => "GPU",
            };
            let held: Vec<&locks::Lock> = st.locks.iter().filter(|l| l.resource == res).collect();
            let i_hold = held.iter().any(|l| l.owner_pid == me);
            let full = held.len() >= n && n > 1;
            for (i, l) in held.iter().enumerate() {
                let row = adw::ActionRow::new();
                row.set_title(title);
                {
                    let mine = l.owner_pid == me;
                    let game = game_name(l.game_id)
                        .map(|g| format!(" · {g}"))
                        .unwrap_or_default();
                    let idle = l
                        .idle_deadline()
                        .filter(|d| *d < l.expires_at)
                        .map(|d| tr!(", freed at {v1} if Studio stays unused", v1 = clock(d)))
                        .unwrap_or_default();
                    let mut sub = tr!(
                        "{holder_label}{v2}{game} · {v3} (until {v4}, hard cap {v5}{idle})",
                        holder_label = l.holder_label,
                        v2 = if mine { tr!(" (this window)") } else { "" },
                        game,
                        v3 = mins_left(l.deadline()),
                        v4 = clock(l.expires_at),
                        v5 = clock(l.max_until),
                        idle
                    );
                    if full && i + 1 == held.len() {
                        sub = format!("{sub}\n{}", tr!("all {n} places taken", n));
                    }
                    row.set_subtitle(&sub);
                    if mine {
                        row.add_suffix(&self.button(
                            tr!("Release"),
                            StudioAction::Release(res),
                            None,
                        ));
                    } else {
                        row.add_suffix(&self.button(
                            tr!("Break"),
                            StudioAction::Break(Box::new((*l).clone())),
                            Some("destructive-action"),
                        ));
                    }
                }
                self.locks.append(&row);
            }
            // A free place: one row to take it (one is enough: the window holds at most one).
            if held.len() < n && !i_hold {
                let row = adw::ActionRow::new();
                row.set_title(title);
                row.set_subtitle(&if n > 1 {
                    tr!("free · {v1} of {n} places taken", v1 = held.len(), n)
                } else {
                    tr!("free").to_string()
                });
                row.add_suffix(&self.button(tr!("Take"), StudioAction::Take(res), None));
                self.locks.append(&row);
            }
        }

        clear(&self.queue);
        if st.queue.is_empty() {
            let r = adw::ActionRow::new();
            r.set_title(tr!("Nobody is waiting"));
            self.queue.append(&r);
        }
        for (i, w) in st.queue.iter().enumerate() {
            let r = adw::ActionRow::new();
            r.set_title(&format!("#{} {} — {}", i + 1, w.holder_label, w.resource));
            let game = game_name(w.game_id).unwrap_or_default();
            r.set_subtitle(&tr!(
                "{game} waiting since {v1}",
                game,
                v1 = clock(w.enqueued_at)
            ));
            self.queue.append(&r);
        }

        let selected = selected_game.and_then(|s| games::get(&ctx.db, s).ok());
        match &selected {
            Some(g) => self.open_title.set_markup(&tr!(
                "<b>{v1}</b>\n<small>{v2}</small>",
                v1 = glib::markup_escape_text(&g.name),
                v2 = glib::markup_escape_text(
                    &games::world_file(&ctx.config, g)
                        .map(|p| rovibe_core::util::display_path(&p))
                        .unwrap_or_default()
                )
            )),
            None => self
                .open_title
                .set_text(tr!("Select a game in the sidebar")),
        }
        self.open_buttons.set_sensitive(selected.is_some());

        clear(&self.recent);
        let entries = journal::recent(&ctx.db, None, now() - 7 * 86400, 200).unwrap_or_default();
        let mut shown = 0;
        for e in entries.iter().filter(|e| {
            ["lock.", "studio.", "world.", "gpu."]
                .iter()
                .any(|p| e.action.starts_with(p))
        }) {
            let r = adw::ActionRow::new();
            r.set_title(&format!("{}  {}  {}", clock(e.at), e.actor, e.action));
            let d: String = e.detail.to_string().chars().take(160).collect();
            r.set_subtitle(&glib::markup_escape_text(&d));
            self.recent.append(&r);
            shown += 1;
            if shown == 15 {
                break;
            }
        }
        if shown == 0 {
            let r = adw::ActionRow::new();
            r.set_title(tr!("Nothing yet"));
            self.recent.append(&r);
        }
    }
}

/// A spin row for how many may hold `res` at once (also in Settings).
pub fn holders_row(res: Resource, value: usize) -> adw::SpinRow {
    let (title, subtitle) = match res {
        Resource::Studio => (
            tr!("Studios open at once"),
            tr!("Agents holding the studio lock at the same time, each in its own Studio window"),
        ),
        Resource::Gpu => (
            tr!("GPU jobs at once"),
            tr!(
                "Holders of the GPU lock at the same time (music, voices, 3D…): raise it only if your GPU has the memory"
            ),
        ),
    };
    adw::SpinRow::builder()
        .title(title)
        .subtitle(subtitle)
        .adjustment(&gtk::Adjustment::new(
            value as f64,
            1.0,
            f64::from(rovibe_core::config::MAX_LOCK_HOLDERS),
            1.0,
            1.0,
            0.0,
        ))
        .numeric(true)
        .build()
}

/// The `rovibe` command next to this executable, else on PATH.
pub fn rovibe_bin() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("rovibe")))
        .filter(|p| p.exists())
        .unwrap_or_else(|| "rovibe".into())
}

/// Runs `rovibe <args> --json` in the background and calls `done` with the parsed answer or the error.
pub fn run_rovibe(
    args: Vec<String>,
    done: impl FnOnce(Result<serde_json::Value, String>) + 'static,
) {
    let mut argv: Vec<std::ffi::OsString> = vec![rovibe_bin().into()];
    argv.extend(args.into_iter().map(Into::into));
    argv.push("--json".into());
    let refs: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_os_str()).collect();
    let proc = match gio::Subprocess::newv(
        &refs,
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    ) {
        Ok(p) => p,
        Err(e) => return done(Err(e.to_string())),
    };
    glib::spawn_future_local(async move {
        let r = proc.communicate_utf8_future(None).await;
        let out = match r {
            Ok((Some(o), _)) => o.to_string(),
            Ok((None, _)) => String::new(),
            Err(e) => return done(Err(e.to_string())),
        };
        let v: serde_json::Value = match serde_json::from_str(&out) {
            Ok(v) => v,
            Err(_) => return done(Err(tr!("unexpected answer: {out}", out))),
        };
        match v.get("error").and_then(|e| e.as_str()) {
            Some(e) => done(Err(e.to_string())),
            None => done(Ok(v)),
        }
    });
}
