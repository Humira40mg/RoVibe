//! "Today" page: the day's journal in plain words (today.rs): a few counters, who worked and what it
//! cost (time and tokens), and what happened, newest first.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::i18n::tr;
use rovibe_core::today::{self, Digest};
use rovibe_core::tr;

use crate::dialogs::Shared;

/// Lines shown (the rest is in `rovibe journal`).
const LINES_SHOWN: usize = 150;

pub struct TodayPage {
    pub root: gtk::Widget,
    ctx: Shared,
    body: gtk::Box,
}

fn hhmm(t: i64) -> String {
    let t = t + rovibe_core::live::local_offset(t);
    format!(
        "{:02}:{:02}",
        t.rem_euclid(86400) / 3600,
        t.rem_euclid(3600) / 60
    )
}

fn tile(value: u64, label: &str, class: &str) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
    b.add_css_class(class);
    b.add_css_class("rv-tile");
    b.add_css_class("rv-today-tile");
    let v = gtk::Label::new(Some(&value.to_string()));
    v.add_css_class("rv-title");
    v.add_css_class("title-1");
    v.set_xalign(0.0);
    let l = gtk::Label::new(Some(label));
    l.set_xalign(0.0);
    l.add_css_class("heading");
    b.append(&v);
    b.append(&l);
    b.upcast()
}

impl TodayPage {
    pub fn new(ctx: Shared) -> Rc<TodayPage> {
        let body = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let root = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(
                &adw::Clamp::builder()
                    .maximum_size(900)
                    .child(&body)
                    .margin_top(18)
                    .margin_bottom(24)
                    .margin_start(18)
                    .margin_end(18)
                    .build(),
            )
            .build();
        let page = Rc::new(TodayPage {
            root: root.upcast(),
            ctx,
            body,
        });
        let p = Rc::downgrade(&page);
        page.root.connect_map(move |_| {
            if let Some(p) = p.upgrade() {
                p.refresh();
            }
        });
        page
    }

    pub fn refresh(self: &Rc<Self>) {
        let (paths, env) = {
            let c = self.ctx.borrow();
            (c.paths.clone(), c.config.default_environment().cloned())
        };
        let me = self.clone();
        glib::spawn_future_local(async move {
            let d = gio::spawn_blocking(move || {
                let ctx = rovibe_core::Ctx::open().ok()?;
                let since = rovibe_core::live::day_start(rovibe_core::util::now());
                today::digest(&ctx.db, &paths, env.as_ref(), since).ok()
            })
            .await
            .ok()
            .flatten();
            if let Some(d) = d {
                me.show(&d);
            }
        });
    }

    fn show(&self, d: &Digest) {
        while let Some(c) = self.body.first_child() {
            self.body.remove(&c);
        }
        let title = gtk::Label::new(Some(tr!("Today")));
        title.add_css_class("rv-title");
        title.add_css_class("title-1");
        title.set_xalign(0.0);
        self.body.append(&title);

        let tiles = gtk::FlowBox::new();
        tiles.set_selection_mode(gtk::SelectionMode::None);
        tiles.set_max_children_per_line(5);
        tiles.set_min_children_per_line(5);
        tiles.set_homogeneous(true);
        tiles.set_column_spacing(10);
        tiles.set_row_spacing(10);
        for (i, (label, n)) in d.counts.iter().enumerate() {
            let class = ["rv-card-mustard", "rv-card-teal", "rv-card-cream"][i % 3];
            tiles.append(&tile(*n, tr(label), class));
        }
        self.body.append(&tiles);

        if !d.people.is_empty() {
            let g = adw::PreferencesGroup::builder()
                .title(tr!("Who worked"))
                .description(tr!(
                    "Time from start to last activity; tokens from Claude Code's transcripts."
                ))
                .build();
            for p in &d.people {
                let mut sub = format!(
                    "{} · {}",
                    tr!("{n} session(s)", n = p.sessions),
                    rovibe_core::usage::short(&p.usage)
                );
                if !p.models.is_empty() {
                    sub.push_str(&format!(" · {}", p.models.join(", ")));
                }
                // Their costliest tools, so a habit that fills the conversation shows.
                let top: Vec<String> = p
                    .tools
                    .iter()
                    .filter(|t| t.tokens > 0)
                    .take(3)
                    .map(|t| {
                        format!(
                            "{} {}",
                            rovibe_core::usage::tool_label(&t.name),
                            rovibe_core::usage::count(t.tokens)
                        )
                    })
                    .collect();
                if !top.is_empty() {
                    sub.push('\n');
                    sub.push_str(&tr!("Biggest answers: {list}", list = top.join(", ")));
                }
                g.add(
                    &adw::ActionRow::builder()
                        .title(glib::markup_escape_text(&p.name).as_str())
                        .subtitle(glib::markup_escape_text(&sub).as_str())
                        .subtitle_lines(3)
                        .build(),
                );
            }
            self.body.append(&g);
        }

        let tools: Vec<_> = d.tools.iter().filter(|t| t.tokens > 0).take(8).collect();
        if !tools.is_empty() {
            let g = adw::PreferencesGroup::builder()
                .title(tr!("What filled the conversations"))
                .description(tr!(
                    "The tools whose answers took the most room. An answer stays in the conversation and is \
                     read again (from the cache) at every later turn: a big one costs many times."
                ))
                .build();
            let most = tools[0].tokens.max(1) as f64;
            for t in tools {
                let row = adw::ActionRow::builder()
                    .title(
                        glib::markup_escape_text(rovibe_core::usage::tool_label(&t.name)).as_str(),
                    )
                    .subtitle(
                        glib::markup_escape_text(&tr!(
                            "{calls} call(s) · about {tokens} tokens",
                            calls = t.calls,
                            tokens = rovibe_core::usage::count(t.tokens)
                        ))
                        .as_str(),
                    )
                    .build();
                let bar = gtk::LevelBar::builder()
                    .min_value(0.0)
                    .max_value(1.0)
                    .value(t.tokens as f64 / most)
                    .width_request(140)
                    .valign(gtk::Align::Center)
                    .build();
                // One colour: a short bar is not a warning.
                for o in [
                    gtk::LEVEL_BAR_OFFSET_LOW,
                    gtk::LEVEL_BAR_OFFSET_HIGH,
                    gtk::LEVEL_BAR_OFFSET_FULL,
                ] {
                    bar.remove_offset_value(Some(o));
                }
                row.add_suffix(&bar);
                g.add(&row);
            }
            self.body.append(&g);
        }

        let g = adw::PreferencesGroup::builder()
            .title(tr!("What happened"))
            .build();
        if d.lines.is_empty() {
            g.add(
                &adw::ActionRow::builder()
                    .title(tr!("Nothing yet today."))
                    .build(),
            );
        }
        for l in d.lines.iter().take(LINES_SHOWN) {
            // Who as a label of its own: "You" + a phrase in the third person would read wrong.
            let who = l.who.clone().unwrap_or_else(|| tr!("You").to_string());
            let mut title = tr(l.what).to_string();
            if let Some(g) = &l.game {
                title.push_str(&format!(" · {g}"));
            }
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&title).as_str())
                .build();
            if !l.detail.is_empty() {
                row.set_subtitle(glib::markup_escape_text(&l.detail).as_str());
            }
            let time = gtk::Label::new(Some(&hhmm(l.at)));
            time.add_css_class("dim-label");
            time.add_css_class("numeric");
            row.add_prefix(&time);
            let w = gtk::Label::new(Some(&who));
            w.add_css_class("rv-chip");
            if l.who.is_none() {
                w.add_css_class("rv-chip-orange");
            }
            w.set_valign(gtk::Align::Center);
            row.add_prefix(&w);
            g.add(&row);
        }
        self.body.append(&g);
    }
}
