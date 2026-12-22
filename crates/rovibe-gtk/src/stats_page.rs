//! "Stats" page (plan §7): each game's live numbers, computed by RoVibe from what the game's Live module
//! records (live.rs): tiles graded for Roblox's recommendations, players online, one row per day, the
//! funnels, events and currencies. Clicking any number opens its chart over 24 hours, 7, 30 or 90 days
//! or everything recorded, against the stretch before (live_chart.rs), with the annotations (publishes,
//! updates…). "All games" compares the games. Roblox's own analytics stay on the Creator Hub.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use rovibe_core::games::{self, Game};
use rovibe_core::live_chart::{self, Chart, Metric, Range, Unit};
use rovibe_core::stats;
use rovibe_core::util::now;

use gtk::glib;
use rovibe_core::live;

use crate::dialogs::Shared;
use crate::studio_page::run_rovibe;

mod feedback_view;

/// The chart's colour (blue), the stretch before (grey), annotations (amber).
const LINE: (f64, f64, f64) = (0.38, 0.63, 0.92);
const ANNOTATION: (f64, f64, f64) = (0.97, 0.78, 0.30);
/// Funnel steps, from the first to the last (blue to green).
const FUNNEL_FROM: (f64, f64, f64) = (0.33, 0.56, 0.93);
const FUNNEL_TO: (f64, f64, f64) = (0.18, 0.74, 0.55);

fn today() -> String {
    stats::day_of(now())
}

/// A number for people, in its unit.
fn fmt_value(unit: Unit, v: f64) -> String {
    match unit {
        Unit::Seconds => live::duration(Some(v)),
        Unit::Rate => format!("{:.1} %", v * 100.0),
        _ if v.abs() >= 100_000.0 => format!("{:.0}k", v / 1000.0),
        _ if v.abs() >= 10_000.0 => format!("{:.1}k", v / 1000.0),
        _ if v.fract().abs() > 1e-6 && v.abs() < 100.0 => format!("{v:.1}"),
        _ => format!("{v:.0}"),
    }
}

/// The name of a metric, as its tile says it.
fn metric_label(m: &Metric) -> String {
    match m {
        Metric::Online => tr!("Players online").into(),
        Metric::Players => tr!("Players").into(),
        Metric::New => tr!("New players").into(),
        Metric::Sessions => tr!("Sessions").into(),
        Metric::Playtime => tr!("Average playtime").into(),
        Metric::Session => tr!("Average session").into(),
        Metric::Bounce => tr!("Bounce").into(),
        Metric::D1 => tr!("D1 retention").into(),
        Metric::D7 => tr!("D7 retention").into(),
        Metric::D30 => tr!("D30 retention").into(),
        Metric::Event(n) => tr!("Event « {name} »", name = n),
        Metric::Earned(n) => tr!("{currency} earned", currency = n),
        Metric::Spent(n) => tr!("{currency} spent", currency = n),
        Metric::Funnel(n) => tr!("Funnel « {name} »", name = n),
        Metric::Robux => tr!("Robux spent").into(),
    }
}

/// What a chart's points are.
fn metric_help(m: &Metric) -> String {
    match m {
        Metric::Online => tr!("The most players on the game's servers at the same time in each period.").into(),
        Metric::Players => tr!("Different players who played in each period.").into(),
        Metric::New => tr!("Players whose first session RoVibe knows of started in each period.").into(),
        Metric::Sessions => tr!("Sessions (join to leave) that started in each period.").into(),
        Metric::Playtime => tr!(
            "Time played per player, all their sessions together (Roblox's « playtime per user », a key signal of its recommendations)."
        )
        .into(),
        Metric::Session => tr!("Average length of the finished sessions that started in each period.").into(),
        Metric::Bounce => tr!(
            "Share of new players whose first session lasted less than 60 seconds (Roblox's « first-play bounce »)."
        )
        .into(),
        Metric::D1 => tr!(
            "Each point is one day's new players: the share of them who played again the next day. A day appears once that next day is over."
        )
        .into(),
        Metric::D7 | Metric::D30 => tr!(
            "Each point is one day's new players: the share of them who played again {days} days later. A day appears once that later day is over.",
            days = m.retention_days().unwrap_or(1)
        ),
        Metric::Event(_) => tr!("How many times the game logged this event.").into(),
        Metric::Earned(_) | Metric::Spent(_) => tr!("Amount of this currency, all players together.").into(),
        Metric::Robux => tr!(
            "Robux players spent on game passes and developer products. You get about 70 % of it (Roblox keeps \
             the rest), paid out a few days later."
        )
        .into(),
        Metric::Funnel(_) => tr!(
            "Share of the attempts that reached the funnel's last step, of those that reached its first (players, for onboarding)."
        )
        .into(),
    }
}

/// What the big number of a chart is.
fn total_label(c: &Chart) -> String {
    match &c.metric {
        Metric::Online => tr!("peak").into(),
        Metric::Players => tr!("different players").into(),
        Metric::Playtime if c.range == Range::Day => tr!("per player").into(),
        Metric::Playtime => tr!("per player and day").into(),
        Metric::Session => tr!("average").into(),
        Metric::Bounce | Metric::D1 | Metric::D7 | Metric::D30 | Metric::Funnel(_) => {
            tr!("over the period").into()
        }
        _ => tr!("total").into(),
    }
}

fn range_label(r: Range) -> &'static str {
    match r {
        Range::Day => tr!("24 h"),
        Range::Week => tr!("7 days"),
        Range::Month => tr!("30 days"),
        Range::Quarter => tr!("90 days"),
        Range::All => tr!("All"),
    }
}

/// A local time as the chart's labels show it.
fn local(t: i64, format: &str) -> String {
    glib::DateTime::from_unix_local(t)
        .ok()
        .and_then(|x| x.format(format).ok())
        .map(|x| x.to_string())
        .unwrap_or_default()
}

/// Makes a widget look and act clickable.
fn clickable(w: &impl IsA<gtk::Widget>, tip_suffix: bool, on: impl Fn() + 'static) {
    let w = w.as_ref();
    w.add_css_class("rv-clickable");
    w.set_cursor_from_name(Some("pointer"));
    if tip_suffix {
        let tip = w.tooltip_text().map(|t| t.to_string()).unwrap_or_default();
        let more = tr!("Click to see its chart over time.");
        w.set_tooltip_text(Some(&if tip.is_empty() {
            more.to_string()
        } else {
            format!("{tip}\n\n{more}")
        }));
    }
    let click = gtk::GestureClick::new();
    click.connect_released(move |g, _, _, _| {
        g.set_state(gtk::EventSequenceState::Claimed);
        on();
    });
    w.add_controller(click);
}

pub struct StatsPage {
    pub root: gtk::Widget,
    ctx: Shared,
    toast: Rc<dyn Fn(&str)>,
    game: gtk::DropDown,
    game_model: gtk::StringList,
    slugs: RefCell<Vec<String>>,
    status: gtk::Label,
    banner: adw::Banner,
    body: gtk::Box,
    sidebar_game: RefCell<Option<String>>,
    stale: Cell<bool>,
    filling: Cell<bool>,
    env_name: RefCell<Option<String>>,
    instrument_btn: gtk::Button,
    /// Live stats: the section of the shown game (refreshed after each read), the read in flight,
    /// when the data store record was last read, and the last error (reads slow down while it lasts).
    live_box: RefCell<Option<(gtk::Box, Game)>>,
    live_polling: Cell<bool>,
    live_record_at: Cell<i64>,
    live_error: RefCell<Option<String>>,
    live_next: Cell<i64>,
    /// Days the Live section shows: 1 (today) or 7.
    live_days: Cell<u32>,
    /// Starts an agent on a game with a task (the app's « + Agent »).
    ask_agent: Rc<dyn Fn(String, String)>,
    /// The Feedback view (players' feedback) in place of the numbers, its switch, its filters, and how
    /// many feedbacks there were at the last look (a new one rebuilds the view).
    feedback_view: Cell<bool>,
    feedback_btn: gtk::ToggleButton,
    feedback_filter: RefCell<String>,
    feedback_kind: RefCell<String>,
    feedback_seen: Cell<i64>,
    annotate_btn: gtk::Button,
}

impl StatsPage {
    pub fn new(
        ctx: Shared,
        toast: Rc<dyn Fn(&str)>,
        ask_agent: Rc<dyn Fn(String, String)>,
    ) -> Rc<StatsPage> {
        let game_model = gtk::StringList::new(&[tr!("All games")]);
        let game = gtk::DropDown::builder().model(&game_model).build();
        let status = gtk::Label::new(None);
        status.add_css_class("dim-label");
        status.set_hexpand(true);
        status.set_xalign(0.0);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let annotate = gtk::Button::with_label(tr!("Annotate…"));
        annotate.set_tooltip_text(Some(tr!(
            "Mark a day on the charts: a publish, an update, an ad campaign…"
        )));
        let instrument = gtk::Button::with_label(tr!("Add Stats module"));
        instrument.set_tooltip_text(Some(
            tr!("Add the RoVibe Stats module to the game's code, so its own events, funnels and currency are measured"),
        ));
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        bar.set_margin_top(8);
        bar.set_margin_bottom(8);
        bar.set_margin_start(12);
        bar.set_margin_end(12);
        let numbers_btn = gtk::ToggleButton::with_label(tr!("Numbers"));
        let feedback_btn = gtk::ToggleButton::with_label(tr!("Feedback"));
        feedback_btn.set_group(Some(&numbers_btn));
        feedback_btn.set_tooltip_text(Some(tr!(
            "What players told your games (bugs, suggestions), sorted and answered by you or an agent"
        )));
        // For screenshots: ROVIBE_STATS_VIEW=feedback opens the Feedback view.
        let start_feedback = std::env::var("ROVIBE_STATS_VIEW").is_ok_and(|v| v == "feedback");
        numbers_btn.set_active(!start_feedback);
        feedback_btn.set_active(start_feedback);
        let views = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        views.add_css_class("linked");
        views.append(&numbers_btn);
        views.append(&feedback_btn);
        for w in [
            game.upcast_ref::<gtk::Widget>(),
            views.upcast_ref(),
            status.upcast_ref(),
            instrument.upcast_ref(),
            annotate.upcast_ref(),
        ] {
            bar.append(w);
        }
        let banner = adw::Banner::builder()
            .title(tr!(
                "No key for live stats yet: RoVibe cannot read what your games record"
            ))
            .button_label(tr!("Add the key…"))
            .revealed(false)
            .build();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.set_margin_top(12);
        body.set_margin_bottom(12);
        body.set_margin_start(12);
        body.set_margin_end(12);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&body)
            .vexpand(true)
            .build();
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&bar);
        root.append(&banner);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&scroll);

        let page = Rc::new(StatsPage {
            root: root.upcast(),
            ctx,
            toast,
            game,
            game_model,
            slugs: RefCell::new(vec![]),
            status,
            banner,
            body,
            sidebar_game: RefCell::default(),
            stale: Cell::new(true),
            filling: Cell::new(false),
            env_name: RefCell::new(None),
            instrument_btn: instrument.clone(),
            live_box: RefCell::new(None),
            live_polling: Cell::new(false),
            live_record_at: Cell::new(0),
            live_error: RefCell::new(None),
            live_next: Cell::new(0),
            // For screenshots: ROVIBE_LIVE_DAYS=7 opens the Live section on the last 7 days.
            live_days: Cell::new(
                match std::env::var("ROVIBE_LIVE_DAYS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                {
                    Some(7) => 7,
                    _ => 1,
                },
            ),
            ask_agent,
            feedback_view: Cell::new(start_feedback),
            feedback_btn: feedback_btn.clone(),
            feedback_filter: RefCell::new("open".into()),
            feedback_kind: RefCell::new(String::new()),
            feedback_seen: Cell::new(0),
            annotate_btn: annotate.clone(),
        });
        page.update_feedback_badge();
        let p = page.clone();
        feedback_btn.connect_toggled(move |b| {
            if p.feedback_view.get() != b.is_active() {
                p.feedback_view.set(b.is_active());
                p.reload();
            }
        });
        // Live stats: read the games' queues while the window is open, whatever page is shown.
        let weak = Rc::downgrade(&page);
        glib::timeout_add_seconds_local(1, move || match weak.upgrade() {
            Some(p) => {
                p.poll_live();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        let p = page.clone();
        page.root.connect_map(move |_| {
            if p.stale.get() {
                p.reload();
            }
        });
        let p = page.clone();
        page.game.connect_selected_notify(move |_| {
            if !p.filling.get() {
                p.reload();
            }
        });
        let p = page.clone();
        annotate.connect_clicked(move |_| p.annotate_dialog());
        let p = page.clone();
        instrument.connect_clicked(move |b| p.instrument(b));
        let p = page.clone();
        page.banner.connect_button_clicked(move |_| p.key_dialog());
        // For screenshots: ROVIBE_FEEDBACK_REPLY=<id> opens the reply dialog of a feedback.
        if let Some(id) = std::env::var("ROVIBE_FEEDBACK_REPLY")
            .ok()
            .and_then(|v| v.parse::<i64>().ok())
        {
            let p = page.clone();
            glib::timeout_add_seconds_local_once(2, move || {
                if let Ok(f) = rovibe_core::feedback::get(&p.ctx.borrow().db, id) {
                    p.reply_dialog(&f);
                }
            });
        }
        // For screenshots: ROVIBE_STATS_CHART=<metric>[@<range>] opens a chart of the shown game.
        if let Ok(spec) = std::env::var("ROVIBE_STATS_CHART") {
            let p = page.clone();
            glib::timeout_add_seconds_local_once(2, move || {
                let (m, r) = spec.split_once('@').unwrap_or((&spec, "30d"));
                if let (Some(g), Some(m)) = (p.selected(), Metric::parse(m)) {
                    p.open_chart(&g, m, Range::parse(r).unwrap_or(Range::Month));
                }
            });
        }
        page
    }

    fn selected(&self) -> Option<Game> {
        let i = self.game.selected() as usize;
        let slug = (i > 0)
            .then(|| self.slugs.borrow().get(i - 1).cloned())
            .flatten()?;
        games::get(&self.ctx.borrow().db, &slug).ok()
    }

    /// Picks the game selected in the sidebar.
    /// The sidebar re-selects its row on every rebuild: only a different game moves the drop-down, so
    /// that "All games" picked here stays.
    pub fn set_game(self: &Rc<Self>, slug: Option<&str>) {
        if self.sidebar_game.borrow().as_deref() == slug {
            return;
        }
        *self.sidebar_game.borrow_mut() = slug.map(str::to_string);
        self.select(slug);
    }

    fn select(self: &Rc<Self>, slug: Option<&str>) {
        self.fill_games();
        let pos = slug
            .and_then(|s| self.slugs.borrow().iter().position(|g| g == s))
            .map(|i| i as u32 + 1);
        if let Some(p) = pos {
            if self.game.selected() != p {
                self.game.set_selected(p);
            }
        }
    }

    fn env(&self) -> Option<String> {
        self.ctx
            .borrow()
            .config
            .default_environment()
            .map(|e| e.name.clone())
    }

    /// Called on every window refresh: reloads only when the environment or its games changed.
    pub fn env_changed(self: &Rc<Self>) {
        let env = self.env();
        let slugs: Vec<String> = env
            .as_deref()
            .map(|n| games::list_active(&self.ctx.borrow().db, Some(n)).unwrap_or_default())
            .unwrap_or_default()
            .into_iter()
            .map(|g| g.slug)
            .collect();
        if *self.env_name.borrow() == env && *self.slugs.borrow() == slugs {
            return;
        }
        self.reload();
    }

    fn fill_games(&self) {
        let env = self.env();
        let list = env
            .as_deref()
            .map(|n| games::list_active(&self.ctx.borrow().db, Some(n)).unwrap_or_default())
            .unwrap_or_default();
        let slugs: Vec<String> = list.iter().map(|g| g.slug.clone()).collect();
        *self.env_name.borrow_mut() = env;
        if *self.slugs.borrow() == slugs {
            return;
        }
        let keep = self.selected().map(|g| g.slug);
        self.filling.set(true);
        let mut names = vec![tr!("All games").to_string()];
        names.extend(list.iter().map(|g| g.name.clone()));
        self.game_model.splice(
            0,
            self.game_model.n_items(),
            &names.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        let pos = keep
            .and_then(|k| slugs.iter().position(|s| *s == k))
            .map_or(0, |i| i as u32 + 1);
        *self.slugs.borrow_mut() = slugs;
        self.game.set_selected(pos);
        self.filling.set(false);
    }

    fn has_key(&self) -> bool {
        live::key(&self.ctx.borrow().paths).ok().flatten().is_some()
    }

    pub fn reload(self: &Rc<Self>) {
        if !self.root.is_mapped() {
            self.stale.set(true);
            return;
        }
        self.stale.set(false);
        self.fill_games();
        self.banner.set_revealed(!self.has_key());
        while let Some(c) = self.body.first_child() {
            self.body.remove(&c);
        }
        self.live_box.replace(None);
        let feedback = self.feedback_view.get();
        self.instrument_btn.set_visible(!feedback);
        self.annotate_btn.set_visible(!feedback);
        match (self.selected(), feedback) {
            (g, true) => self.show_feedback(g.as_ref()),
            (Some(g), false) => self.show_game(&g),
            (None, false) => self.show_overview(),
        }
    }

    /// The window starts: bring every game's Live module up to this RoVibe's version (the game runs it
    /// from its next upload or publish).
    pub fn update_modules(self: &Rc<Self>) {
        if !self.ctx.borrow().config.stats.update_live_module
            || std::env::var_os("ROVIBE_NO_MODULE_UPDATE").is_some()
        {
            return;
        }
        let (done, failed) = {
            let ctx = self.ctx.borrow();
            rovibe_core::instrument::update_live_all(&ctx.db, &ctx.config)
        };
        // A refreshed skill alone is not worth a toast.
        let modules: Vec<_> = done
            .iter()
            .filter(|u| u.from.is_none_or(|f| f < u.to))
            .collect();
        if !modules.is_empty() {
            let names: Vec<String> = modules.iter().map(|u| u.game.clone()).collect();
            (self.toast)(&tr!(
                "Live module updated to v{version} in {games}: it runs in the game from its next upload or publish",
                version = rovibe_core::instrument::template_live_version(),
                games = names.join(", ")
            ));
        }
        if let Some((g, e)) = failed.first() {
            (self.toast)(&tr!(
                "Could not update the Live module of {game}: {e}",
                game = g,
                e
            ));
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Overview

    fn show_overview(self: &Rc<Self>) {
        self.status.set_text("");
        self.status.set_tooltip_text(None);
        self.instrument_btn.set_label(tr!("Add Stats module"));
        let list: Vec<Game> = self
            .env_name
            .borrow()
            .as_deref()
            .map(|n| games::list_active(&self.ctx.borrow().db, Some(n)).unwrap_or_default())
            .unwrap_or_default();
        if list.is_empty() {
            self.body.append(
                &adw::StatusPage::builder()
                    .icon_name("x-office-spreadsheet-symbolic")
                    .title(tr!("Game stats"))
                    .description(tr!(
                        "Add a game with its universe id and the RoVibe Stats module to see its live numbers here."
                    ))
                    .vexpand(true)
                    .build(),
            );
            return;
        }
        let title = gtk::Label::new(Some(tr!("Every game, live")));
        title.add_css_class("title-3");
        title.set_xalign(0.0);
        self.body.append(&title);
        let sub = gtk::Label::new(Some(tr!(
            "Today and the last 7 days, from what each game's Live module records. Click a game to open it."
        )));
        sub.add_css_class("dim-label");
        sub.set_xalign(0.0);
        sub.set_wrap(true);
        self.body.append(&sub);
        let grid = gtk::Grid::builder()
            .column_spacing(24)
            .row_spacing(8)
            .build();
        grid.add_css_class("card");
        grid.add_css_class("rv-tile");
        let heads = [
            tr!("Game"),
            tr!("Online"),
            tr!("Players today"),
            tr!("Players (7 d)"),
            tr!("Playtime (7 d)"),
            tr!("Session (7 d)"),
            tr!("Bounce (7 d)"),
            tr!("D1"),
            tr!("D7"),
            tr!("D30"),
        ];
        for (c, h) in heads.iter().enumerate() {
            let l = gtk::Label::new(Some(h));
            l.add_css_class("dim-label");
            l.add_css_class("caption");
            l.set_xalign(if c == 0 { 0.0 } else { 1.0 });
            grid.attach(&l, c as i32, 0, 1, 1);
        }
        let t = now();
        let pct = |r: Option<f64>| r.map_or("–".to_string(), |x| format!("{:.1} %", x * 100.0));
        let ret = |r: &live::Retention| {
            if r.cohort == 0 {
                "–".to_string()
            } else {
                pct(r.rate)
            }
        };
        for (r, g) in list.iter().enumerate() {
            let r = r as i32 + 1;
            let name = gtk::Button::with_label(&g.name);
            name.add_css_class("flat");
            name.set_halign(gtk::Align::Start);
            let me = self.clone();
            let slug = g.slug.clone();
            name.connect_clicked(move |_| me.select(Some(&slug)));
            grid.attach(&name, 0, r, 1, 1);
            let (snap, period) = {
                let db = &self.ctx.borrow().db;
                (
                    live::snapshot(db, g.id, t).ok(),
                    live::period(db, g.id, t, 7).ok(),
                )
            };
            let cells: Vec<String> = match (snap.filter(|s| s.since.is_some()), period) {
                (Some(s), Some(p)) => vec![
                    s.online.to_string(),
                    s.players_today.to_string(),
                    p.total.players.to_string(),
                    live::duration(p.playtime_per_player_day_s()),
                    live::duration(p.total.avg_session_s),
                    pct(p.total.bounce()),
                    ret(&p.d1),
                    ret(&p.d7),
                    ret(&p.d30),
                ],
                _ => {
                    let mut v = vec!["–".to_string(); 9];
                    v[0] = if g.universe_id.is_none() {
                        tr!("no universe id").into()
                    } else {
                        tr!("no live data yet").into()
                    };
                    v
                }
            };
            for (c, v) in cells.iter().enumerate() {
                let l = gtk::Label::new(Some(v));
                l.set_xalign(1.0);
                l.add_css_class("numeric");
                grid.attach(&l, c as i32 + 1, r, 1, 1);
            }
        }
        self.body.append(&grid);
    }

    // ---------------------------------------------------------------------------------------------
    // One game

    fn show_game(self: &Rc<Self>, g: &Game) {
        self.status.set_text("");
        self.status.set_tooltip_text(None);
        let added = {
            let ctx = self.ctx.borrow();
            rovibe_core::instrument::installed(&ctx.config, g)
        };
        let shipped = rovibe_core::instrument::template_live_version();
        match &added {
            Some(dir) => {
                self.instrument_btn.set_label(tr!("Stats module ✓"));
                self.instrument_btn.set_tooltip_text(Some(&tr!("The game has the RoVibe Stats module ({dir}). Click to restore missing files, bring the Live module up to date and refresh the agents' skill", dir = dir.display())));
            }
            None => {
                self.instrument_btn.set_label(tr!("Add Stats module"));
                self.instrument_btn.set_tooltip_text(Some(
                    tr!("Add the RoVibe Stats module to the game's code, so its own events, funnels and currency are measured"),
                ));
            }
        }
        // The Live module: the code folder's version, and the one the published game runs.
        let in_code = added.as_ref().and_then(|d| {
            std::fs::read_to_string(d.join("Live.luau"))
                .or_else(|_| std::fs::read_to_string(d.join("live.ts")))
                .ok()
                .and_then(|t| rovibe_core::instrument::live_version(&t))
        });
        let running = live::running_module_version(&self.ctx.borrow().db, g.id)
            .ok()
            .flatten();
        let notice = match (in_code, running) {
            (Some(c), _) if c < shipped => Some(tr!(
                "The Live module in the game's code is v{code}; RoVibe has v{shipped}. Click « Stats module ✓ » to update it.",
                code = c,
                shipped
            )),
            (_, Some(r)) if r < shipped => Some(tr!(
                "The published game runs Live module v{running}; v{shipped} is in its code folder: it runs from the next upload or publish.",
                running = r,
                shipped
            )),
            _ => None,
        };
        // Places of the game without the Live module: players sent there look like they quit.
        let silent = live::silent_places(&self.ctx.borrow().db, g.id, now()).unwrap_or_default();
        let silent = (!silent.is_empty()).then(|| {
            tr!(
                "These places of the game send no live data: {places}. Add the Live module to their code: players sent there look like they quit, so their lobby stay can count as a bounce.",
                places = live::place_names(&silent)
            )
        });
        for n in notice.into_iter().chain(silent) {
            let l = gtk::Label::new(Some(&n));
            l.add_css_class("caption");
            l.add_css_class("rv-notice");
            l.set_wrap(true);
            l.set_xalign(0.0);
            self.body.append(&l);
        }
        let live = gtk::Box::new(gtk::Orientation::Vertical, 12);
        self.body.append(&live);
        *self.live_box.borrow_mut() = Some((live, g.clone()));
        self.refresh_live();

        // Annotations of the last 90 days.
        let annotations = {
            let ctx = self.ctx.borrow();
            stats::annotations(
                &ctx.db,
                &ctx.config,
                g,
                &stats::add_days(&today(), -90).unwrap_or_default(),
            )
            .unwrap_or_default()
        };
        if !annotations.is_empty() {
            let l = gtk::Label::new(Some(tr!("Annotations")));
            l.add_css_class("heading");
            l.set_xalign(0.0);
            l.set_margin_top(8);
            self.body.append(&l);
            for a in annotations.iter().rev().take(12) {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let t = gtk::Label::new(Some(&format!(
                    "{}  {}  {}{}",
                    a.day,
                    a.kind,
                    a.text,
                    a.author
                        .as_deref()
                        .map(|x| format!("  · {x}"))
                        .unwrap_or_default()
                )));
                t.set_xalign(0.0);
                t.set_hexpand(true);
                t.set_ellipsize(gtk::pango::EllipsizeMode::End);
                row.append(&t);
                if let Some(id) = a.id {
                    let rm = gtk::Button::from_icon_name("user-trash-symbolic");
                    rm.add_css_class("flat");
                    rm.set_tooltip_text(Some(tr!("Remove this annotation")));
                    let me = self.clone();
                    rm.connect_clicked(move |_| {
                        let _ = stats::remove_annotation(&me.ctx.borrow().db, id);
                        me.reload();
                    });
                    row.append(&rm);
                }
                self.body.append(&row);
            }
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Live stats

    /// Called every second: reads the games' queues every `live.poll_seconds` (a minute while reads
    /// fail), the games' data store record every `live.record_seconds` (at once on start: the day so far), through `rovibe live poll` in the background.
    fn poll_live(self: &Rc<Self>) {
        let (enabled, every, record_every) = {
            let c = &self.ctx.borrow().config.live;
            (
                c.enabled,
                c.poll_seconds.max(2) as i64,
                c.record_seconds.max(10) as i64,
            )
        };
        let t = now();
        if !enabled
            || self.live_polling.get()
            || t < self.live_next.get()
            || std::env::var_os("ROVIBE_NO_LIVE").is_some()
        {
            return;
        }
        let has_universe = games::list_active(&self.ctx.borrow().db, None)
            .map(|l| l.iter().any(|g| g.universe_id.is_some()))
            .unwrap_or(false);
        let has_key = live::key(&self.ctx.borrow().paths).ok().flatten().is_some();
        if !has_universe || !has_key {
            self.live_next.set(t + 30);
            return;
        }
        let mut args: Vec<String> = vec!["live".into(), "poll".into()];
        let record = t - self.live_record_at.get() >= record_every;
        if record {
            self.live_record_at.set(t);
        } else {
            args.push("--queue-only".into());
        }
        self.live_polling.set(true);
        let me = self.clone();
        run_rovibe(args, move |r| {
            me.live_polling.set(false);
            let left = r.as_ref().is_ok_and(|v| {
                v.as_array()
                    .into_iter()
                    .flatten()
                    .any(|x| x["record_left"].as_u64().unwrap_or(0) > 0)
            });
            if left {
                me.live_record_at.set(0); // more of the day to read: next round
            }
            let error = match r {
                Ok(v) => v.as_array().into_iter().flatten().find_map(|x| {
                    x["error"]
                        .as_str()
                        .map(|e| format!("{}: {e}", x["game"].as_str().unwrap_or("")))
                }),
                Err(e) => Some(e),
            };
            me.live_next
                .set(now() + if error.is_some() { 60 } else { every });
            me.live_error.replace(error);
            me.refresh_live();
            me.feedback_arrived();
        });
    }

    /// Rebuilds the live section of the shown game from the database.
    fn refresh_live(self: &Rc<Self>) {
        let Some((bx, g)) = self.live_box.borrow().clone() else {
            return;
        };
        if !bx.is_mapped() && bx.first_child().is_some() {
            return;
        }
        while let Some(c) = bx.first_child() {
            bx.remove(&c);
        }
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = gtk::Label::new(Some(tr!("Live")));
        title.add_css_class("title-3");
        head.append(&title);
        let t = now();
        let (snap, series) = {
            let ctx = self.ctx.borrow();
            (
                live::snapshot(&ctx.db, g.id, t).ok(),
                live::online_series(&ctx.db, g.id, t - 3600, t + 60, 60).unwrap_or_default(),
            )
        };
        let state = gtk::Label::new(None);
        state.add_css_class("dim-label");
        state.add_css_class("caption");
        state.set_xalign(0.0);
        state.set_hexpand(true);
        state.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let has_key = self.has_key();
        let text = if g.universe_id.is_none() {
            tr!("needs the game's universe id").to_string()
        } else if !has_key {
            tr!(
                "needs a key: set a « live » key (menu › API keys…). Needed: {v1}",
                v1 = live::SCOPES
            )
        } else if let Some(e) = self.live_error.borrow().as_ref() {
            tr!("read failed: {e}", e)
        } else {
            match snap.as_ref().and_then(|s| s.last_batch) {
                Some(b) if t as f64 - b < 90.0 => tr!("updated {v1} s ago", v1 = (t as f64 - b).max(0.0) as i64),
                Some(b) => tr!("no data since {v1} (no server online)", v1 = crate::app::ago(b as i64)),
                None => tr!("waiting for the game's first data (it needs the Live module and a published server)")
                    .to_string(),
            }
        };
        state.set_text(&text);
        state.set_tooltip_text(Some(&text));
        head.append(&state);
        // Today or the last 7 days.
        let days = self.live_days.get();
        let today_btn = gtk::ToggleButton::with_label(tr!("Today"));
        let week_btn = gtk::ToggleButton::with_label(tr!("7 days"));
        week_btn.set_group(Some(&today_btn));
        if days == 1 {
            today_btn.set_active(true);
        } else {
            week_btn.set_active(true);
        }
        for (b, n) in [(&today_btn, 1u32), (&week_btn, 7u32)] {
            let me = self.clone();
            b.connect_toggled(move |b| {
                if b.is_active() && me.live_days.get() != n {
                    me.live_days.set(n);
                    me.refresh_live();
                }
            });
        }
        let switch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        switch.add_css_class("linked");
        switch.append(&today_btn);
        switch.append(&week_btn);
        head.append(&switch);
        let ask = gtk::Button::with_label(tr!("Ask an agent to analyse…"));
        ask.set_tooltip_text(Some(tr!(
            "Starts an agent on this game that reads its live stats (7 days and today) and the game's design \
             documents, explains what holds the game back in Roblox's recommendations and proposes the best \
             improvements. It changes nothing until you choose."
        )));
        {
            let me = self.clone();
            let slug = g.slug.clone();
            ask.connect_clicked(move |_| {
                let lang = rovibe_core::gdd::language_name(rovibe_core::i18n::language());
                (me.ask_agent)(slug.clone(), live::analysis_task(7, lang));
            });
        }
        head.append(&ask);
        bx.append(&head);
        let Some(s) = snap.filter(|s| s.since.is_some()) else {
            return;
        };
        if days > 1 {
            let p = live::period(&self.ctx.borrow().db, g.id, t, days);
            match p {
                Ok(p) => self.live_period(&bx, &g, &p),
                Err(e) => bx.append(&gtk::Label::new(Some(&e.to_string()))),
            }
            return;
        }
        let pct = |r: Option<f64>| {
            r.map(|x| format!("{:.1} %", x * 100.0))
                .unwrap_or_else(|| "–".into())
        };
        let ret = |r: &live::Retention| {
            if r.cohort == 0 {
                "–".to_string()
            } else {
                pct(r.rate)
            }
        };
        let grades = live::grades(&s);
        let tiles: Vec<LiveTile> = vec![
            LiveTile {
                label: tr!("Online now").into(),
                value: s.online.to_string(),
                sub: if s.servers == 1 {
                    tr!(
                        "1 server · peak today {peak_today}",
                        peak_today = s.peak_today
                    )
                } else {
                    tr!(
                        "{servers} servers · peak today {peak_today}",
                        servers = s.servers,
                        peak_today = s.peak_today
                    )
                },
                help: tr!("Players on the game's servers right now (each server reports every 10 s)").into(),
                grade: None,
                metric: Metric::Online,
                range: Range::Day,
            },
            LiveTile {
                label: tr!("Players today").into(),
                value: s.players_today.to_string(),
                sub: tr!(
                    "{new_today} new · {sessions_today} sessions",
                    new_today = s.new_today,
                    sessions_today = s.sessions_today
                ),
                help: tr!(
                    "Players who played since midnight (local time); new = first session RoVibe knows of"
                )
                .into(),
                grade: None,
                metric: Metric::Players,
                range: Range::Week,
            },
            LiveTile {
                label: tr!("Average playtime").into(),
                value: live::duration(s.playtime_per_player_s),
                sub: tr!(
                    "per player today · {players_today} players",
                    players_today = s.players_today
                ),
                help: tr!(
                    "Time played today per player, all their sessions together (Roblox's « playtime per user », \
                 a key signal of its recommendations, counted up to 60 min a day)"
                )
                .into(),
                grade: Some("playtime"),
                metric: Metric::Playtime,
                range: Range::Week,
            },
            LiveTile {
                label: tr!("Average session").into(),
                value: live::duration(s.avg_session_s),
                sub: tr!(
                    "{sessions_today} sessions today",
                    sessions_today = s.sessions_today
                ),
                help: tr!(
                    "Average length of one session (join to leave), over today's finished sessions"
                )
                .into(),
                grade: Some("session"),
                metric: Metric::Session,
                range: Range::Week,
            },
            LiveTile {
                label: tr!("Bounce").into(),
                value: pct(s.bounce),
                sub: tr!(
                    "{bounced} of {bounce_base} new players",
                    bounced = s.bounced,
                    bounce_base = s.bounce_base
                ),
                help: tr!(
                    "Share of today's new players whose first session lasted less than 60 seconds (Roblox's \
                 « first-play bounce », a negative signal of its recommendations)"
                )
                .into(),
                grade: Some("bounce"),
                metric: Metric::Bounce,
                range: Range::Week,
            },
            LiveTile {
                label: tr!("D1 (so far)").into(),
                value: ret(&s.d1_today),
                sub: tr!(
                    "{returned}/{cohort} · full day {v3}",
                    returned = s.d1_today.returned,
                    cohort = s.d1_today.cohort,
                    v3 = ret(&s.d1)
                ),
                help: tr!(
                    "Yesterday's new players who came back today; full day = the day before yesterday's, back yesterday"
                )
                .into(),
                grade: Some("d1"),
                metric: Metric::D1,
                range: Range::Month,
            },
            LiveTile {
                label: tr!("D7 (so far)").into(),
                value: ret(&s.d7_today),
                sub: tr!(
                    "{returned}/{cohort} · full day {v3}",
                    returned = s.d7_today.returned,
                    cohort = s.d7_today.cohort,
                    v3 = ret(&s.d7)
                ),
                help: tr!(
                    "New players of 7 days ago who came back today; full day = 8 days ago, back yesterday"
                )
                .into(),
                grade: Some("d7"),
                metric: Metric::D7,
                range: Range::Month,
            },
            LiveTile {
                label: tr!("D30 (so far)").into(),
                value: ret(&s.d30_today),
                sub: tr!(
                    "{returned}/{cohort} · full day {v3}",
                    returned = s.d30_today.returned,
                    cohort = s.d30_today.cohort,
                    v3 = ret(&s.d30)
                ),
                help: tr!(
                    "New players of 30 days ago who came back today; full day = 31 days ago, back yesterday. It needs \
                     31 days of live data."
                )
                .into(),
                grade: Some("d30"),
                metric: Metric::D30,
                range: Range::Quarter,
            },
        ];
        bx.append(&self.live_tiles(&g, tiles, &grades));

        // Players online, last hour.
        let area = gtk::DrawingArea::new();
        area.set_content_height(90);
        area.add_css_class("rv-chart");
        area.set_tooltip_text(Some(tr!("Players online, last 60 minutes")));
        let from = t - 3600;
        area.set_draw_func(move |a, cr, w, h| {
            let pts: Vec<(f64, Option<f64>)> = series
                .iter()
                .map(|p| ((p.0 - from) as f64 / 3600.0, Some(p.1 as f64)))
                .collect();
            sparkline(a, cr, w, h, &pts, tr!("−60 min"));
        });
        {
            let me = self.clone();
            let g = g.clone();
            clickable(&area, true, move || {
                me.open_chart(&g, Metric::Online, Range::Day)
            });
        }
        bx.append(&area);
        self.activity(
            &bx,
            &g,
            &s.funnels,
            &s.events,
            &s.economy,
            Range::Week,
            tr!("Today"),
        );
    }

    /// The Live tiles, coloured by their grade for Roblox's recommendations; each opens its chart.
    fn live_tiles(
        self: &Rc<Self>,
        g: &Game,
        tiles: Vec<LiveTile>,
        grades: &[live::Graded],
    ) -> gtk::FlowBox {
        let flow = gtk::FlowBox::new();
        flow.set_selection_mode(gtk::SelectionMode::None);
        flow.set_max_children_per_line(4);
        flow.set_min_children_per_line(2);
        flow.set_column_spacing(12);
        flow.set_row_spacing(12);
        flow.set_homogeneous(true);
        for tile in tiles {
            let card = gtk::Box::new(gtk::Orientation::Vertical, 2);
            card.add_css_class("card");
            card.add_css_class("rv-tile");
            let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let l = gtk::Label::new(Some(&tile.label));
            l.add_css_class("dim-label");
            l.set_xalign(0.0);
            l.set_hexpand(true);
            top.append(&l);
            let graded = tile.grade.and_then(|k| grades.iter().find(|g| g.key == k));
            let mut tip = tile.help.clone();
            if let Some(gr) = graded {
                match gr.grade {
                    Some(grade) => {
                        let class = format!("rv-grade-{}", grade.key());
                        card.add_css_class(&class);
                        let badge = gtk::Label::new(Some(rovibe_core::i18n::tr(grade.label())));
                        badge.add_css_class("rv-grade-badge");
                        badge.add_css_class(&class);
                        top.append(&badge);
                        tip.push_str(&tr!("\n\nFor Roblox's recommendations: {v1} ({basis}), compared with other Roblox games.", v1 = rovibe_core::i18n::tr(grade.label()).to_lowercase(), basis = gr.basis));
                    }
                    None => tip.push_str(&tr!("\n\nNot graded yet: {basis}.", basis = gr.basis)),
                }
            }
            let v = gtk::Label::new(Some(&tile.value));
            v.add_css_class("title-1");
            v.set_xalign(0.0);
            let d = gtk::Label::new(Some(&tile.sub));
            d.add_css_class("caption");
            d.add_css_class("dim-label");
            d.set_xalign(0.0);
            d.set_ellipsize(gtk::pango::EllipsizeMode::End);
            card.append(&top);
            card.append(&v);
            card.append(&d);
            card.set_tooltip_text(Some(&tip));
            let me = self.clone();
            let g = g.clone();
            let (m, r) = (tile.metric.clone(), tile.range);
            clickable(&card, true, move || me.open_chart(&g, m.clone(), r));
            flow.insert(&card, -1);
        }
        flow
    }

    /// The Live section over the last days: tiles, one row per day, players online, and the period's
    /// funnels, events and currencies.
    fn live_period(self: &Rc<Self>, bx: &gtk::Box, g: &Game, p: &live::Period) {
        let pct = |r: Option<f64>| {
            r.map(|x| format!("{:.1} %", x * 100.0))
                .unwrap_or_else(|| "–".into())
        };
        let ret = |r: &live::Retention| {
            if r.cohort == 0 {
                "–".to_string()
            } else {
                pct(r.rate)
            }
        };
        let tot = &p.total;
        let grades = live::grades_over(&p.as_snapshot(), Some(p.days));
        let tiles: Vec<LiveTile> = vec![
            LiveTile {
                label: tr!("Players").into(),
                value: tot.players.to_string(),
                sub: tr!(
                    "{new} new · {sessions} sessions",
                    new = tot.new_players,
                    sessions = tot.sessions
                ),
                help: tr!("Different players over the days shown; new = first session RoVibe knows of").into(),
                grade: None,
                metric: Metric::Players,
                range: Range::Month,
            },
            LiveTile {
                label: tr!("Peak online").into(),
                value: p.peak_online.to_string(),
                sub: tr!("most players at once").into(),
                help: tr!("The most players on the game's servers at the same time").into(),
                grade: None,
                metric: Metric::Online,
                range: Range::Week,
            },
            LiveTile {
                label: tr!("Average playtime").into(),
                value: live::duration(p.playtime_per_player_day_s()),
                sub: tr!("per player and day").into(),
                help: tr!(
                    "Time played per player on each day they played (Roblox's « playtime per user », a key signal \
                     of its recommendations, counted up to 60 min a day)"
                )
                .into(),
                grade: Some("playtime"),
                metric: Metric::Playtime,
                range: Range::Month,
            },
            LiveTile {
                label: tr!("Average session").into(),
                value: live::duration(tot.avg_session_s),
                sub: tr!("{sessions} sessions", sessions = tot.sessions),
                help: tr!("Average length of one session (join to leave), over the finished sessions").into(),
                grade: Some("session"),
                metric: Metric::Session,
                range: Range::Month,
            },
            LiveTile {
                label: tr!("Bounce").into(),
                value: pct(tot.bounce()),
                sub: tr!(
                    "{bounced} of {bounce_base} new players",
                    bounced = tot.bounced,
                    bounce_base = tot.bounce_base
                ),
                help: tr!(
                    "Share of new players whose first session lasted less than 60 seconds (Roblox's « first-play \
                     bounce », a negative signal of its recommendations)"
                )
                .into(),
                grade: Some("bounce"),
                metric: Metric::Bounce,
                range: Range::Month,
            },
            LiveTile {
                label: tr!("D1").into(),
                value: ret(&p.d1),
                sub: tr!(
                    "{returned}/{cohort} back the next day",
                    returned = p.d1.returned,
                    cohort = p.d1.cohort
                ),
                help: tr!("New players who came back the next day, over the full days shown").into(),
                grade: Some("d1"),
                metric: Metric::D1,
                range: Range::Month,
            },
            LiveTile {
                label: tr!("D7").into(),
                value: ret(&p.d7),
                sub: tr!(
                    "{returned}/{cohort} back 7 days later",
                    returned = p.d7.returned,
                    cohort = p.d7.cohort
                ),
                help: tr!("New players of 8 to 14 days ago who came back 7 days after their first day").into(),
                grade: Some("d7"),
                metric: Metric::D7,
                range: Range::Month,
            },
            LiveTile {
                label: tr!("D30").into(),
                value: ret(&p.d30),
                sub: tr!(
                    "{returned}/{cohort} back 30 days later",
                    returned = p.d30.returned,
                    cohort = p.d30.cohort
                ),
                help: tr!(
                    "New players of 31 to 37 days ago who came back 30 days after their first day. It needs 31 days \
                     of live data."
                )
                .into(),
                grade: Some("d30"),
                metric: Metric::D30,
                range: Range::Quarter,
            },
        ];
        bx.append(&self.live_tiles(g, tiles, &grades));

        if p.since.is_some_and(|s| s > p.from as f64) {
            let since = p.since.unwrap_or(0.0) as i64;
            let l = gtk::Label::new(Some(&tr!(
                "Live data started {v1}: the days before have no numbers, and players from before then count as new.",
                v1 = crate::app::ago(since)
            )));
            l.add_css_class("caption");
            l.add_css_class("dim-label");
            l.set_xalign(0.0);
            l.set_wrap(true);
            bx.append(&l);
        }

        // One row per day, today last; each column header opens its chart.
        let grid = gtk::Grid::new();
        grid.set_column_spacing(18);
        grid.set_row_spacing(4);
        grid.add_css_class("card");
        grid.add_css_class("rv-tile");
        let heads: [(&str, Option<Metric>); 9] = [
            (tr!("Day"), None),
            (tr!("Players"), Some(Metric::Players)),
            (tr!("New"), Some(Metric::New)),
            (tr!("Sessions"), Some(Metric::Sessions)),
            (tr!("Playtime / player"), Some(Metric::Playtime)),
            (tr!("Session"), Some(Metric::Session)),
            (tr!("Bounce"), Some(Metric::Bounce)),
            (tr!("D1"), Some(Metric::D1)),
            (tr!("Peak"), Some(Metric::Online)),
        ];
        for (c, (h, m)) in heads.iter().enumerate() {
            let l = gtk::Label::new(Some(h));
            l.add_css_class("dim-label");
            l.add_css_class("caption");
            l.set_xalign(if c == 0 { 0.0 } else { 1.0 });
            if let Some(m) = m.clone() {
                let me = self.clone();
                let g = g.clone();
                let r = if m == Metric::Online {
                    Range::Week
                } else {
                    Range::Month
                };
                clickable(&l, true, move || me.open_chart(&g, m.clone(), r));
            }
            grid.attach(&l, c as i32, 0, 1, 1);
        }
        for (r, d) in p.per_day.iter().enumerate() {
            let n = &d.numbers;
            let cells = [
                local(d.day_start + 43200, "%a %d/%m"),
                n.players.to_string(),
                n.new_players.to_string(),
                n.sessions.to_string(),
                live::duration(n.playtime_per_player_s()),
                live::duration(n.avg_session_s),
                pct(n.bounce()),
                ret(&d.d1),
                d.peak_online.to_string(),
            ];
            for (c, v) in cells.iter().enumerate() {
                let l = gtk::Label::new(Some(v));
                l.set_xalign(if c == 0 { 0.0 } else { 1.0 });
                l.add_css_class("numeric");
                grid.attach(&l, c as i32, r as i32 + 1, 1, 1);
            }
        }
        bx.append(&grid);

        // Players online over the days: the most of each hour.
        let series = live::online_series(&self.ctx.borrow().db, g.id, p.from, p.now + 60, 3600)
            .unwrap_or_default();
        let area = gtk::DrawingArea::new();
        area.set_content_height(110);
        area.add_css_class("rv-chart");
        area.set_tooltip_text(Some(tr!("Players online, most of each hour")));
        let (from, to) = (p.from, p.now);
        area.set_draw_func(move |a, cr, w, h| {
            let span = (to - from).max(1) as f64;
            // An hour without any count (no server, or nothing recorded) breaks the line.
            let mut pts: Vec<(f64, Option<f64>)> = vec![];
            let mut prev: Option<i64> = None;
            for p in &series {
                if prev.is_some_and(|q| p.0 - q > 3600) {
                    pts.push(((p.0 - from) as f64 / span, None));
                }
                pts.push(((p.0 - from) as f64 / span, Some(p.1 as f64)));
                prev = Some(p.0);
            }
            sparkline(a, cr, w, h, &pts, "");
        });
        {
            let me = self.clone();
            let g = g.clone();
            clickable(&area, true, move || {
                me.open_chart(&g, Metric::Online, Range::Week)
            });
        }
        bx.append(&area);
        let label = tr!("{days} days", days = p.days);
        self.activity(
            bx,
            g,
            &p.funnels,
            &p.events,
            &p.economy,
            Range::Month,
            &label,
        );
    }

    /// Funnels, events and currencies, each opening its chart over `range`.
    #[allow(clippy::too_many_arguments)] // the three lists and where they are shown
    fn activity(
        self: &Rc<Self>,
        bx: &gtk::Box,
        g: &Game,
        funnels: &[live::Funnel],
        events: &[live::Named],
        economy: &[live::Currency],
        range: Range,
        when: &str,
    ) {
        let robux = {
            let t = now();
            live::robux(&self.ctx.borrow().db, g.id, t, live::day_start(t)).ok()
        };
        if !funnels.is_empty() || robux.is_some() {
            let l = gtk::Label::new(Some(&if funnels.is_empty() {
                tr!("Robux").to_string()
            } else {
                tr!("Funnels and Robux · {when}", when)
            }));
            l.add_css_class("heading");
            l.set_xalign(0.0);
            l.set_margin_top(6);
            bx.append(&l);
            let flow = gtk::FlowBox::new();
            flow.set_selection_mode(gtk::SelectionMode::None);
            flow.set_max_children_per_line(2);
            flow.set_min_children_per_line(1);
            flow.set_column_spacing(12);
            flow.set_row_spacing(12);
            flow.set_homogeneous(true);
            for f in funnels {
                let card = funnel_view(f);
                card.set_tooltip_text(Some(tr!(
                    "Each bar: how many reached the step (players for onboarding, attempts for other funnels). \
                     The red mark shows where most are lost."
                )));
                let me = self.clone();
                let g = g.clone();
                let m = Metric::Funnel(f.name.clone());
                clickable(&card, true, move || me.open_chart(&g, m.clone(), range));
                flow.insert(&card, -1);
            }
            if let Some(r) = &robux {
                let card = robux_view(r);
                let me = self.clone();
                let g = g.clone();
                clickable(&card, true, move || me.open_chart(&g, Metric::Robux, range));
                // Right of the first funnel, where the space was empty.
                flow.insert(&card, 1);
            }
            bx.append(&flow);
        }
        if !events.is_empty() {
            let l = gtk::Label::new(Some(&tr!("Events · {when}", when)));
            l.add_css_class("heading");
            l.set_xalign(0.0);
            l.set_margin_top(6);
            bx.append(&l);
            let list = gtk::ListBox::new();
            list.add_css_class("boxed-list");
            list.set_selection_mode(gtk::SelectionMode::None);
            let most = events.iter().map(|e| e.count).max().unwrap_or(1).max(1) as f64;
            for e in events.iter().take(12) {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                row.set_margin_top(6);
                row.set_margin_bottom(6);
                row.set_margin_start(12);
                row.set_margin_end(12);
                let name = gtk::Label::new(Some(&e.name));
                name.set_xalign(0.0);
                name.set_width_chars(18);
                name.set_ellipsize(gtk::pango::EllipsizeMode::End);
                let bar = gtk::LevelBar::for_interval(0.0, 1.0);
                bar.set_value(e.count as f64 / most);
                bar.set_hexpand(true);
                bar.set_valign(gtk::Align::Center);
                bar.add_css_class("rv-bar");
                let n = gtk::Label::new(Some(&e.count.to_string()));
                n.add_css_class("numeric");
                n.set_width_chars(7);
                n.set_xalign(1.0);
                let go = gtk::Image::from_icon_name("go-next-symbolic");
                go.add_css_class("dim-label");
                row.append(&name);
                row.append(&bar);
                row.append(&n);
                row.append(&go);
                let r = gtk::ListBoxRow::new();
                r.set_child(Some(&row));
                r.set_tooltip_text(Some(&tr!(
                    "« {name} » logged {count} times",
                    name = e.name,
                    count = e.count
                )));
                let me = self.clone();
                let g = g.clone();
                let m = Metric::Event(e.name.clone());
                clickable(&r, true, move || me.open_chart(&g, m.clone(), range));
                list.append(&r);
            }
            bx.append(&list);
        }
        if !economy.is_empty() {
            let l = gtk::Label::new(Some(&tr!("Economy · {when}", when)));
            l.add_css_class("heading");
            l.set_xalign(0.0);
            l.set_margin_top(6);
            bx.append(&l);
            let list = gtk::ListBox::new();
            list.add_css_class("boxed-list");
            list.set_selection_mode(gtk::SelectionMode::None);
            for c in economy {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                row.set_margin_top(4);
                row.set_margin_bottom(4);
                row.set_margin_start(12);
                row.set_margin_end(8);
                let name = gtk::Label::new(Some(&c.currency));
                name.set_xalign(0.0);
                name.set_hexpand(true);
                row.append(&name);
                for (text, m) in [
                    (
                        tr!("+{v} earned", v = fmt_value(Unit::Amount, c.earned)),
                        Metric::Earned(c.currency.clone()),
                    ),
                    (
                        tr!("−{v} spent", v = fmt_value(Unit::Amount, c.spent)),
                        Metric::Spent(c.currency.clone()),
                    ),
                ] {
                    let b = gtk::Button::with_label(&text);
                    b.add_css_class("flat");
                    b.set_tooltip_text(Some(tr!("Click to see its chart over time.")));
                    let me = self.clone();
                    let g = g.clone();
                    b.connect_clicked(move |_| me.open_chart(&g, m.clone(), range));
                    row.append(&b);
                }
                list.append(&row);
            }
            bx.append(&list);
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Charts

    /// The chart of one number of a game, with its time ranges.
    fn open_chart(self: &Rc<Self>, g: &Game, metric: Metric, range: Range) {
        let range = if range.fits(&metric) {
            range
        } else {
            Range::Week
        };
        let d = adw::Dialog::builder()
            .title(format!("{} · {}", metric_label(&metric), g.name))
            .content_width(900)
            .content_height(600)
            .build();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
        body.set_margin_top(12);
        body.set_margin_bottom(18);
        body.set_margin_start(18);
        body.set_margin_end(18);

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let numbers = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let value = gtk::Label::new(None);
        value.add_css_class("title-1");
        value.set_xalign(0.0);
        let under = gtk::Label::new(None);
        under.set_xalign(0.0);
        under.set_use_markup(true);
        under.add_css_class("caption");
        numbers.append(&value);
        numbers.append(&under);
        numbers.set_hexpand(true);
        top.append(&numbers);
        let ranges = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        ranges.add_css_class("linked");
        ranges.set_valign(gtk::Align::Center);
        top.append(&ranges);
        body.append(&top);

        let help = gtk::Label::new(Some(&metric_help(&metric)));
        help.add_css_class("dim-label");
        help.set_wrap(true);
        help.set_xalign(0.0);
        body.append(&help);

        let state: Rc<RefCell<Option<ChartState>>> = Rc::new(RefCell::new(None));
        let hover: Rc<Cell<Option<f64>>> = Rc::new(Cell::new(None));
        let area = gtk::DrawingArea::new();
        area.set_content_height(340);
        area.set_vexpand(true);
        area.add_css_class("rv-chart");
        {
            let (state, hover) = (state.clone(), hover.clone());
            area.set_draw_func(move |a, cr, w, h| {
                if let Some((c, ann)) = state.borrow().as_ref() {
                    draw_chart(a, cr, w as f64, h as f64, c, ann, hover.get());
                }
            });
        }
        let motion = gtk::EventControllerMotion::new();
        let (hv, ar) = (hover.clone(), area.clone());
        motion.connect_motion(move |_, x, _| {
            hv.set(Some(x));
            ar.queue_draw();
        });
        let (hv, ar) = (hover.clone(), area.clone());
        motion.connect_leave(move |_| {
            hv.set(None);
            ar.queue_draw();
        });
        area.add_controller(motion);
        body.append(&area);

        let legend = gtk::Label::new(None);
        legend.set_use_markup(true);
        legend.add_css_class("caption");
        legend.set_xalign(0.0);
        legend.set_wrap(true);
        body.append(&legend);

        // Fills the dialog for a range.
        let fill: Rc<dyn Fn(Range)> = {
            let (me, g, metric) = (self.clone(), g.clone(), metric.clone());
            let (state, area, value, under, legend) = (
                state.clone(),
                area.clone(),
                value.clone(),
                under.clone(),
                legend.clone(),
            );
            Rc::new(move |r: Range| {
                let t = now();
                let (c, ann) = {
                    let ctx = me.ctx.borrow();
                    let c = live_chart::chart(&ctx.db, g.id, &metric, r, t);
                    let c = match c {
                        Ok(c) => c,
                        Err(e) => {
                            value.set_text("–");
                            under.set_text(&format!("{e:#}"));
                            return;
                        }
                    };
                    let from = c.buckets.first().map_or(t, |b| b.start);
                    let ann: Vec<(i64, String)> =
                        stats::annotations(&ctx.db, &ctx.config, &g, &stats::day_of(from - 86400))
                            .unwrap_or_default()
                            .into_iter()
                            .filter_map(|a| {
                                let day = stats::parse_day(&a.day).ok()?;
                                Some((
                                    day + 43200 - live::local_offset(day),
                                    format!("{}: {}", a.kind, a.text),
                                ))
                            })
                            .collect();
                    (c, ann)
                };
                value.set_text(&c.total.map_or("–".to_string(), |v| fmt_value(c.unit, v)));
                let mut line = format!(
                    "{} · {}",
                    glib::markup_escape_text(&total_label(&c)),
                    glib::markup_escape_text(range_label(c.range))
                );
                if let (Some(d), Some(before)) = (c.change(), c.previous_total) {
                    let good = (d >= 0.0) != c.metric.lower_is_better();
                    let colour = if d.abs() < 0.5 {
                        "#999999"
                    } else if good {
                        "#2da44e"
                    } else {
                        "#e5484d"
                    };
                    let shown = if c.unit == Unit::Rate {
                        tr!("{d} pts", d = format!("{d:+.1}"))
                    } else {
                        format!("{d:+.0} %")
                    };
                    line.push_str(&format!(
                        "   <span foreground=\"{colour}\" weight=\"bold\">{}</span> {}",
                        glib::markup_escape_text(&shown),
                        glib::markup_escape_text(&tr!(
                            "vs the {range} before ({v})",
                            range = range_label(c.range),
                            v = fmt_value(c.unit, before)
                        ))
                    ));
                }
                under.set_markup(&line);
                let mut parts = vec![format!(
                    "<span foreground=\"#61a1eb\" weight=\"bold\">━━</span> {}",
                    glib::markup_escape_text(range_label(c.range))
                )];
                if !c.previous.is_empty() {
                    parts.push(format!(
                        "<span foreground=\"#999999\">╍╍</span> {}",
                        glib::markup_escape_text(&tr!(
                            "the {range} before",
                            range = range_label(c.range)
                        ))
                    ));
                }
                if c.metric.grade_key().is_some() {
                    parts.push(format!(
                        "<span foreground=\"#2da44e\">┄┄</span> {}",
                        glib::markup_escape_text(tr!("« good » for Roblox's recommendations"))
                    ));
                }
                if !ann.is_empty() {
                    parts.push(format!(
                        "<span foreground=\"#f7c74d\">┆</span> {}",
                        glib::markup_escape_text(tr!("annotations"))
                    ));
                }
                if let Some(s) = c
                    .since
                    .filter(|s| c.buckets.first().is_some_and(|b| (b.start as f64) < *s))
                {
                    parts.push(
                        glib::markup_escape_text(&tr!(
                            "live data since {when}",
                            when = local(s as i64, "%d/%m/%Y")
                        ))
                        .to_string(),
                    );
                }
                legend.set_markup(&parts.join("     "));
                state.replace(Some((c, ann)));
                area.queue_draw();
            })
        };
        let mut first: Option<gtk::ToggleButton> = None;
        for r in Range::EVERY {
            let b = gtk::ToggleButton::with_label(range_label(r));
            if let Some(f) = &first {
                b.set_group(Some(f));
            } else {
                first = Some(b.clone());
            }
            b.set_sensitive(r.fits(&metric));
            if !r.fits(&metric) {
                b.set_tooltip_text(Some(tr!(
                    "Retention is counted per day: choose 7 days or more"
                )));
            }
            b.set_active(r == range);
            let fill = fill.clone();
            b.connect_toggled(move |b| {
                if b.is_active() {
                    fill(r);
                }
            });
            ranges.append(&b);
        }
        fill(range);

        let header = adw::HeaderBar::new();
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&header);
        tv.set_content(Some(&body));
        d.set_child(Some(&tv));
        d.present(Some(&self.root));
    }

    fn instrument(self: &Rc<Self>, b: &gtk::Button) {
        let Some(g) = self.selected() else {
            return (self.toast)(tr!("Choose a game first"));
        };
        b.set_sensitive(false);
        let b = b.clone();
        let me = self.clone();
        run_rovibe(
            vec!["stats".into(), "instrument".into(), "--game".into(), g.slug],
            move |r| {
                b.set_sensitive(true);
                match r {
                    Ok(v) if v["live_updated"].is_object() => (me.toast)(&tr!(
                        "Live module updated to v{version}: it runs in the game from its next upload or publish",
                        version = v["live_updated"]["to"].as_i64().unwrap_or(0)
                    )),
                    Ok(v) => (me.toast)(&format!(
                        "{} {}",
                        v["module"].as_str().unwrap_or(""),
                        if v["written"].as_array().is_some_and(|w| w
                            .iter()
                            .any(|f| f.as_str().is_some_and(|f| !f.ends_with("SKILL.md"))))
                        {
                            tr!("added: ask an agent to set the game's onboarding steps")
                        } else {
                            tr!("is already there")
                        }
                    )),
                    Err(e) => (me.toast)(&e),
                }
                me.reload();
            },
        );
    }

    fn dialog(
        &self,
        title: &str,
        rows: &[&gtk::Widget],
        action: &str,
    ) -> (adw::Dialog, gtk::Button) {
        let d = adw::Dialog::builder()
            .title(title)
            .content_width(460)
            .build();
        let header = adw::HeaderBar::new();
        let ok = gtk::Button::with_label(action);
        ok.add_css_class("suggested-action");
        header.pack_end(&ok);
        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        for r in rows {
            list.append(*r);
        }
        let b = gtk::Box::new(gtk::Orientation::Vertical, 12);
        b.set_margin_top(12);
        b.set_margin_bottom(12);
        b.set_margin_start(12);
        b.set_margin_end(12);
        b.append(&list);
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&header);
        tv.set_content(Some(&b));
        d.set_child(Some(&tv));
        (d, ok)
    }

    /// Settings › API keys: every key RoVibe uses, shown masked, replaced or removed. Also opened from
    /// the banner of this page.
    pub fn key_dialog(self: &Rc<Self>) {
        use rovibe_core::secrets::{self, Store};
        let paths = self.ctx.borrow().paths.clone();
        let where_ = |s: Store| match s {
            Store::Env => tr!("from its ROVIBE_KEY_… variable"),
            Store::SecretService => tr!("saved in the desktop keyring"),
            Store::File => tr!("saved in a private file"),
        };
        // (key, title, without it, how to create it)
        let mut specs: Vec<(&str, &str, &str, &str)> = vec![
            (
                "live",
                tr!("Live stats"),
                tr!("Not set: the Stats page cannot read what your games record"),
                tr!(
                    "API systems memory-store (queue: dequeue, discard; sorted map: write) and universe-datastores \
                 (objects: list, read, delete; and create, update to reply to players' feedback), on your experiences."
                ),
            ),
            (
                "agent-save",
                tr!("Saved versions (agents)"),
                tr!("Not set: agents cannot upload Saved versions (players never see those)"),
                tr!(
                    "API system universe-places, operation write, on your experiences. The Publish dialog \
                 (Ctrl+Shift+P) uses it too, after you confirm."
                ),
            ),
            (
                "agent-cloud",
                tr!("Cloud actions for agents (optional)"),
                tr!(
                    "Not set: agents cannot see or change your games' Roblox pages (thumbnails, events, shop, \
                     texts) or run Luau tests in the cloud"
                ),
                tr!(
                    "The button opens Roblox's form with the permissions already ticked for your games: give the key \
                     a name, save, copy it and paste it below. Prices, texts and servers never change without your \
                     yes, and agents never publish."
                ),
            ),
            (
                "datastore",
                tr!("Data stores (optional)"),
                tr!("Not set: the Stats page does not read values your games save"),
                tr!(
                    "API system universe-datastores, operation read (objects), on your experiences."
                ),
            ),
        ];
        // The old analytics key, only while one is kept: live stats still use it when no live key is set.
        if secrets::get(&paths, "analytics").ok().flatten().is_some() {
            specs.push((
                "analytics",
                tr!("Old analytics key"),
                "",
                tr!(
                    "No longer needed for Roblox's analytics (they are on the Creator Hub). Live stats use it when \
                     no live key is set, if it has their permissions."
                ),
            ));
        }
        let body = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let intro = gtk::Label::new(Some(tr!(
            "Create each key on create.roblox.com › Creator Dashboard › Open Cloud › API Keys, from your own \
             account, also for group games (group keys cannot read analytics or upload places). One key per \
             line below, with only what it needs. Keys never go into the config, the database or the logs."
        )));
        intro.set_wrap(true);
        intro.set_xalign(0.0);
        intro.add_css_class("dim-label");
        body.append(&intro);
        let mut entries: Vec<(&'static str, adw::PasswordEntryRow)> = vec![];
        for (key, title, unset, how) in specs {
            let current = secrets::get(&paths, key).ok().flatten();
            let group = adw::PreferencesGroup::builder()
                .title(title)
                .description(how)
                .build();
            let state = adw::ActionRow::builder()
                .title(match &current {
                    Some((k, s)) => format!("{} · {}", secrets::masked(k), where_(*s)),
                    None => unset.to_string(),
                })
                .build();
            if key == rovibe_core::cloud::KEY {
                self.cloud_key_row(&group, &state, current.as_ref().map(|(k, _)| k.clone()));
            }
            if matches!(current, Some((_, Store::SecretService | Store::File))) {
                let rm = gtk::Button::with_label(tr!("Remove"));
                rm.add_css_class("flat");
                rm.set_valign(gtk::Align::Center);
                let (me, p, st) = (self.clone(), paths.clone(), state.clone());
                rm.connect_clicked(move |b| {
                    match secrets::remove(&p, key) {
                        Ok(_) => {
                            st.set_title(unset);
                            b.set_visible(false);
                            (me.toast)(&tr!("{title} key removed", title));
                        }
                        Err(e) => (me.toast)(&format!("{e:#}")),
                    }
                    me.reload();
                });
                state.add_suffix(&rm);
            }
            let entry = adw::PasswordEntryRow::builder()
                .title(if current.is_some() {
                    tr!("Replace with a new key")
                } else {
                    tr!("Paste the key here")
                })
                .build();
            group.add(&state);
            group.add(&entry);
            body.append(&group);
            entries.push((key, entry));
        }
        let publish = gtk::Label::new(Some(tr!(
            "Publishing to players (Ctrl+Shift+P) uses the Saved versions key too, after you confirm in the \
             Publish dialog; agents' tools can only send Saved versions."
        )));
        publish.set_wrap(true);
        publish.set_xalign(0.0);
        publish.add_css_class("dim-label");
        publish.add_css_class("caption");
        body.append(&publish);

        let d = adw::Dialog::builder()
            .title(tr!("API keys"))
            .content_width(560)
            .content_height(680)
            .build();
        let header = adw::HeaderBar::new();
        let ok = gtk::Button::with_label(tr!("Save"));
        ok.add_css_class("suggested-action");
        header.pack_end(&ok);
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&header);
        tv.set_content(Some(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .child(
                    &adw::Clamp::builder()
                        .child(&body)
                        .margin_top(12)
                        .margin_bottom(18)
                        .margin_start(12)
                        .margin_end(12)
                        .build(),
                )
                .build(),
        ));
        d.set_child(Some(&tv));
        let me = self.clone();
        let dd = d.clone();
        ok.connect_clicked(move |_| {
            let mut saved = vec![];
            for (key, entry) in &entries {
                let text = entry.text().trim().to_string();
                if text.is_empty() {
                    continue;
                }
                match secrets::set(&paths, key, &text) {
                    Ok(s) => saved.push(format!("{key} {}", where_(s))),
                    Err(e) => return (me.toast)(&format!("{key}: {e:#}")),
                }
            }
            dd.close();
            if saved.is_empty() {
                return;
            }
            (me.toast)(&tr!("Key saved: {v1}", v1 = saved.join(", ")));
            me.reload();
        });
        d.present(Some(&self.root));
    }

    /// The cloud key's button (Roblox's form with the permissions ticked) and, under a key already there,
    /// what Roblox says it lacks.
    fn cloud_key_row(
        &self,
        group: &adw::PreferencesGroup,
        state: &adw::ActionRow,
        key: Option<String>,
    ) {
        use rovibe_core::cloudkey;
        let universes: Vec<i64> = rovibe_core::games::list_active(&self.ctx.borrow().db, None)
            .unwrap_or_default()
            .iter()
            .filter_map(|g| g.universe_id)
            .collect();
        let create = gtk::Button::with_label(tr!("Create on Roblox"));
        create.set_valign(gtk::Align::Center);
        create.connect_clicked(move |b| {
            let w = b.root().and_downcast::<gtk::Window>();
            gtk::UriLauncher::new(&cloudkey::link(&universes)).launch(
                w.as_ref(),
                gtk::gio::Cancellable::NONE,
                |_| {},
            );
        });
        group.set_header_suffix(Some(&create));
        let Some(key) = key else { return };
        state.set_subtitle(tr!("Asking Roblox what this key can do…"));
        state.set_subtitle_lines(4);
        let state = state.downgrade();
        glib::spawn_future_local(async move {
            let r = gtk::gio::spawn_blocking(move || cloudkey::check(&key)).await;
            let Some(state) = state.upgrade() else { return };
            state.set_subtitle(&match r {
                Ok(Ok(r)) if !r.works() => {
                    tr!("Roblox no longer accepts this key: create a new one").to_string()
                }
                Ok(Ok(r)) if r.missing.is_empty() => {
                    tr!("Works, with every permission agents can use").to_string()
                }
                Ok(Ok(r)) => tr!(
                    "Works, without: {list}",
                    list = r
                        .missing
                        .iter()
                        .map(|(s, _)| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                _ => tr!("Roblox did not answer: permissions not checked").to_string(),
            });
        });
    }

    fn annotate_dialog(self: &Rc<Self>) {
        let Some(g) = self.selected() else {
            return (self.toast)(tr!("Choose a game first"));
        };
        let day = adw::EntryRow::builder()
            .title(tr!("Day (YYYY-MM-DD)"))
            .text(today())
            .build();
        let kinds = gtk::StringList::new(&stats::ANNOTATION_KINDS);
        let kind = adw::ComboRow::builder()
            .title(tr!("Kind"))
            .model(&kinds)
            .build();
        let text = adw::EntryRow::builder().title(tr!("What happened")).build();
        crate::dictate::row(&text);
        let (d, ok) = self.dialog(
            &tr!("Annotate « {name} »", name = g.name),
            &[day.upcast_ref(), kind.upcast_ref(), text.upcast_ref()],
            tr!("Add"),
        );
        let me = self.clone();
        let dd = d.clone();
        ok.connect_clicked(move |_| {
            let k = stats::ANNOTATION_KINDS
                [(kind.selected() as usize).min(stats::ANNOTATION_KINDS.len() - 1)];
            let r = stats::annotate(
                &me.ctx.borrow().db,
                g.id,
                day.text().trim(),
                k,
                text.text().trim(),
                None,
                "user",
            );
            match r {
                Ok(_) => {
                    dd.close();
                    me.reload();
                }
                Err(e) => (me.toast)(&format!("{e:#}")),
            }
        });
        d.present(Some(&self.root));
    }
}

/// A chart dialog's chart and its annotations (time, text).
type ChartState = (Chart, Vec<(i64, String)>);

/// A Live tile: what it says, its grade key, and the chart it opens.
struct LiveTile {
    label: String,
    value: String,
    sub: String,
    help: String,
    grade: Option<&'static str>,
    metric: Metric,
    range: Range,
}

fn rgb(cr: &gtk::cairo::Context, c: (f64, f64, f64), a: f64) {
    cr.set_source_rgba(c.0, c.1, c.2, a);
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -pi / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, pi / 2.0);
    cr.arc(x + r, y + h - r, r, pi / 2.0, pi);
    cr.arc(x + r, y + r, r, pi, 1.5 * pi);
    cr.close_path();
}

/// A small line with its area: points at 0..1 across, `None` breaks the line.
fn sparkline(
    a: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    pts: &[(f64, Option<f64>)],
    left_label: &str,
) {
    let fg = a.color();
    let (w, h) = (w as f64, h as f64);
    let max = pts
        .iter()
        .filter_map(|p| p.1)
        .fold(0.0f64, f64::max)
        .max(1.0);
    let (l, r, t, b) = (34.0, 8.0, 10.0, 14.0);
    let x = |f: f64| l + f * (w - l - r);
    let y = |v: f64| t + (1.0 - v / max) * (h - t - b);
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.5);
    cr.set_font_size(10.0);
    cr.move_to(6.0, t + 4.0);
    let _ = cr.show_text(&format!("{max:.0}"));
    cr.move_to(6.0, h - 3.0);
    let _ = cr.show_text(left_label);
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.08);
    cr.move_to(l, y(0.0));
    cr.line_to(w - r, y(0.0));
    let _ = cr.stroke();
    // Runs of points without a gap.
    let mut runs: Vec<Vec<(f64, f64)>> = vec![vec![]];
    for p in pts {
        match p.1 {
            Some(v) => runs.last_mut().unwrap().push((x(p.0), y(v))),
            None => runs.push(vec![]),
        }
    }
    for run in runs.iter().filter(|r| !r.is_empty()) {
        let grad = gtk::cairo::LinearGradient::new(0.0, t, 0.0, y(0.0));
        grad.add_color_stop_rgba(0.0, LINE.0, LINE.1, LINE.2, 0.30);
        grad.add_color_stop_rgba(1.0, LINE.0, LINE.1, LINE.2, 0.02);
        cr.move_to(run[0].0, y(0.0));
        for p in run {
            cr.line_to(p.0, p.1);
        }
        cr.line_to(run[run.len() - 1].0, y(0.0));
        cr.close_path();
        let _ = cr.set_source(&grad);
        let _ = cr.fill();
        rgb(cr, LINE, 1.0);
        cr.set_line_width(2.0);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        for (i, p) in run.iter().enumerate() {
            if i == 0 {
                cr.move_to(p.0, p.1);
            } else {
                cr.line_to(p.0, p.1);
            }
        }
        if run.len() == 1 {
            cr.arc(run[0].0, run[0].1, 2.5, 0.0, std::f64::consts::TAU);
        }
        let _ = cr.stroke();
    }
}

/// Grid step: 1, 2, 2.5 or 5 × 10^k, four of which hold `max`.
fn nice_step(max: f64) -> f64 {
    let raw = (max / 4.0).max(1e-9);
    let p = 10f64.powf(raw.log10().floor());
    [1.0, 2.0, 2.5, 5.0, 10.0]
        .iter()
        .map(|m| m * p)
        .find(|s| s * 4.0 >= max)
        .unwrap_or(10.0 * p)
}

/// A value on the chart's axis.
fn axis_label(unit: Unit, v: f64, step: f64) -> String {
    match unit {
        Unit::Rate => {
            let pct = v * 100.0;
            let d = if step * 100.0 >= 1.0 { 0 } else { 1 };
            format!("{pct:.d$} %")
        }
        Unit::Seconds if step >= 60.0 => tr!("{v} min", v = format!("{:.0}", v / 60.0)),
        Unit::Seconds => format!("{v:.0} s"),
        _ => fmt_value(unit, v),
    }
}

/// The chart of a dialog: grid, the stretch before (dashed), the « good » limit, annotations, the
/// line with its area, and what is under the pointer.
fn draw_chart(
    a: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: f64,
    h: f64,
    c: &Chart,
    annotations: &[(i64, String)],
    hover: Option<f64>,
) {
    let fg = a.color();
    let (fr, fgc, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
    let (left, right, top, bottom) = (64.0, 18.0, 22.0, 30.0);
    let (pw, ph) = (w - left - right, h - top - bottom);
    let n = c.buckets.len();
    if pw <= 10.0 || ph <= 10.0 || n == 0 {
        return;
    }
    cr.select_font_face(
        "Sans",
        gtk::cairo::FontSlant::Normal,
        gtk::cairo::FontWeight::Normal,
    );
    let values: Vec<Option<f64>> = c.buckets.iter().map(|b| b.value).collect();
    let data_max = values
        .iter()
        .chain(c.previous.iter())
        .flatten()
        .fold(0.0f64, |m, v| m.max(*v));
    // The « good » limit, in the chart's unit, when it does not squash the curve.
    let good = c
        .metric
        .grade_key()
        .and_then(live::grade_limits)
        .map(|(l, _)| {
            let v = l[2];
            match c.unit {
                Unit::Seconds => v * 60.0,
                Unit::Rate => v / 100.0,
                _ => v,
            }
        });
    let good = good.filter(|g| data_max == 0.0 || *g <= data_max * 2.5);
    let top_value = data_max
        .max(good.unwrap_or(0.0))
        .max(if c.unit == Unit::Rate { 0.01 } else { 1.0 });
    let step = nice_step(top_value * 1.05);
    let max = step * 4.0;
    let x_of = |i: f64| left + (i + 0.5) / n as f64 * pw;
    let y_of = |v: f64| top + ph - (v / max).clamp(0.0, 1.05) * ph;
    cr.set_font_size(11.0);
    // Grid.
    for i in 0..=4 {
        let v = step * i as f64;
        let y = y_of(v);
        cr.set_source_rgba(fr, fgc, fb, if i == 0 { 0.25 } else { 0.08 });
        cr.set_line_width(1.0);
        cr.move_to(left, y.round() + 0.5);
        cr.line_to(left + pw, y.round() + 0.5);
        let _ = cr.stroke();
        let label = axis_label(c.unit, v, step);
        cr.set_source_rgba(fr, fgc, fb, 0.55);
        if let Ok(e) = cr.text_extents(&label) {
            cr.move_to(left - 8.0 - e.width(), y + 4.0);
        }
        let _ = cr.show_text(&label);
    }
    // Time labels: about six, on round buckets.
    let every = (n as f64 / 6.0).ceil().max(1.0) as usize;
    cr.set_source_rgba(fr, fgc, fb, 0.55);
    for i in (0..n).step_by(every) {
        let b = &c.buckets[i];
        let label = if c.hourly {
            if c.range == Range::Day {
                local(b.start, "%H:%M")
            } else {
                local(b.start, "%a %Hh")
            }
        } else {
            local(b.start + 43200, "%d/%m")
        };
        if let Ok(e) = cr.text_extents(&label) {
            let x = (x_of(i as f64) - e.width() / 2.0).clamp(left - 20.0, w - e.width() - 2.0);
            cr.move_to(x, h - 10.0);
        }
        let _ = cr.show_text(&label);
    }
    // « Good » limit.
    if let Some(g) = good {
        cr.set_source_rgba(0.18, 0.64, 0.31, 0.8);
        cr.set_line_width(1.2);
        cr.set_dash(&[2.0, 4.0], 0.0);
        cr.move_to(left, y_of(g));
        cr.line_to(left + pw, y_of(g));
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
        let label = tr!("good {v}", v = fmt_value(c.unit, g));
        cr.set_font_size(10.0);
        if let Ok(e) = cr.text_extents(&label) {
            cr.move_to(left + pw - e.width() - 4.0, y_of(g) - 4.0);
        }
        let _ = cr.show_text(&label);
        cr.set_font_size(11.0);
    }
    // Annotations: amber dashed lines in their bucket.
    let index_of = |t: i64| c.buckets.iter().position(|b| t >= b.start && t < b.end);
    for (t, text) in annotations {
        let Some(i) = index_of(*t) else { continue };
        let x = x_of(i as f64);
        rgb(cr, ANNOTATION, 0.85);
        cr.set_line_width(1.0);
        cr.set_dash(&[4.0, 3.0], 0.0);
        cr.move_to(x, top);
        cr.line_to(x, top + ph);
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
        cr.arc(x, top, 3.5, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        cr.set_font_size(10.0);
        let label: String = text.chars().take(26).collect();
        cr.move_to((x + 5.0).min(w - 120.0), top - 6.0);
        let _ = cr.show_text(&label);
        cr.set_font_size(11.0);
    }
    // Runs of consecutive values (a missing value breaks the line).
    let runs = |vals: &[Option<f64>]| -> Vec<Vec<(f64, f64)>> {
        let mut out: Vec<Vec<(f64, f64)>> = vec![vec![]];
        for (i, v) in vals.iter().enumerate() {
            match v {
                Some(v) => out.last_mut().unwrap().push((x_of(i as f64), y_of(*v))),
                None => out.push(vec![]),
            }
        }
        out.retain(|r| !r.is_empty());
        out
    };
    // The stretch before.
    if !c.previous.is_empty() {
        cr.set_source_rgba(fr, fgc, fb, 0.35);
        cr.set_line_width(1.5);
        cr.set_dash(&[5.0, 4.0], 0.0);
        for run in runs(&c.previous) {
            for (i, p) in run.iter().enumerate() {
                if i == 0 {
                    cr.move_to(p.0, p.1);
                } else {
                    cr.line_to(p.0, p.1);
                }
            }
            let _ = cr.stroke();
        }
        cr.set_dash(&[], 0.0);
    }
    // The line, its area and its points.
    let base = y_of(0.0);
    for run in runs(&values) {
        let grad = gtk::cairo::LinearGradient::new(0.0, top, 0.0, base);
        grad.add_color_stop_rgba(0.0, LINE.0, LINE.1, LINE.2, 0.32);
        grad.add_color_stop_rgba(1.0, LINE.0, LINE.1, LINE.2, 0.02);
        cr.move_to(run[0].0, base);
        for p in &run {
            cr.line_to(p.0, p.1);
        }
        cr.line_to(run[run.len() - 1].0, base);
        cr.close_path();
        let _ = cr.set_source(&grad);
        let _ = cr.fill();
        rgb(cr, LINE, 1.0);
        cr.set_line_width(2.5);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        for (i, p) in run.iter().enumerate() {
            if i == 0 {
                cr.move_to(p.0, p.1);
            } else {
                cr.line_to(p.0, p.1);
            }
        }
        let _ = cr.stroke();
        if n <= 45 || run.len() == 1 {
            for p in &run {
                cr.arc(p.0, p.1, 3.0, 0.0, std::f64::consts::TAU);
                rgb(cr, LINE, 1.0);
                let _ = cr.fill();
            }
        }
    }
    // No value at all.
    if values.iter().all(Option::is_none) {
        let msg = if c.metric.retention_days().is_some() {
            tr!(
                "No full cohort yet: a day appears once its players have had {days} days to come back.",
                days = c.metric.retention_days().unwrap_or(1)
            )
        } else {
            tr!("No live data for this period yet.").to_string()
        };
        cr.set_source_rgba(fr, fgc, fb, 0.6);
        cr.set_font_size(13.0);
        if let Ok(e) = cr.text_extents(&msg) {
            cr.move_to(left + (pw - e.width()) / 2.0, top + ph / 2.0);
        }
        let _ = cr.show_text(&msg);
    }
    // Under the pointer: the bucket, its value, the one before, its sample, its annotations.
    let Some(hx) = hover else { return };
    if hx < left || hx > left + pw {
        return;
    }
    let i = (((hx - left) / pw * n as f64).floor() as usize).min(n - 1);
    let b = &c.buckets[i];
    let x = x_of(i as f64);
    cr.set_source_rgba(fr, fgc, fb, 0.3);
    cr.set_line_width(1.0);
    cr.move_to(x, top);
    cr.line_to(x, top + ph);
    let _ = cr.stroke();
    if let Some(v) = b.value {
        cr.arc(x, y_of(v), 5.5, 0.0, std::f64::consts::TAU);
        cr.set_source_rgb(1.0, 1.0, 1.0);
        let _ = cr.fill_preserve();
        rgb(cr, LINE, 1.0);
        cr.set_line_width(2.5);
        let _ = cr.stroke();
    }
    let when = if c.hourly {
        format!(
            "{} – {}",
            local(b.start, "%a %d/%m %H:%M"),
            local(b.end, "%H:%M")
        )
    } else {
        local(b.start + 43200, "%A %d/%m/%Y")
    };
    let mut lines = vec![when];
    lines.push(match b.value {
        Some(v) => {
            let mut s = fmt_value(c.unit, v);
            match &c.metric {
                Metric::D1 | Metric::D7 | Metric::D30 | Metric::Bounce | Metric::Funnel(_) => {
                    s.push_str(&format!("  ({:.0}/{:.0})", b.num, b.den));
                }
                Metric::Playtime => s.push_str(&tr!("  ({n} players)", n = b.den as i64)),
                Metric::Session => s.push_str(&tr!("  ({n} sessions)", n = b.den as i64)),
                _ => {}
            }
            s
        }
        None => "–".into(),
    });
    if let Some(Some(p)) = c.previous.get(i) {
        lines.push(tr!("before: {v}", v = fmt_value(c.unit, *p)));
    }
    for (t, text) in annotations {
        if *t >= b.start && *t < b.end {
            lines.push(text.chars().take(40).collect());
        }
    }
    cr.set_font_size(12.0);
    let width = lines
        .iter()
        .filter_map(|l| cr.text_extents(l).ok().map(|e| e.x_advance()))
        .fold(120.0f64, f64::max)
        + 20.0;
    let height = 12.0 + 18.0 * lines.len() as f64;
    let bx = if x + 14.0 + width > w {
        x - 14.0 - width
    } else {
        x + 14.0
    };
    let by = top + 6.0;
    rounded(cr, bx, by, width, height, 8.0);
    cr.set_source_rgba(0.11, 0.11, 0.13, 0.94);
    let _ = cr.fill();
    for (k, l) in lines.iter().enumerate() {
        if k == 1 {
            rgb(cr, (0.62, 0.79, 1.0), 1.0);
            cr.select_font_face(
                "Sans",
                gtk::cairo::FontSlant::Normal,
                gtk::cairo::FontWeight::Bold,
            );
        } else {
            cr.set_source_rgba(0.93, 0.93, 0.95, if k == 0 { 0.7 } else { 0.95 });
            cr.select_font_face(
                "Sans",
                gtk::cairo::FontSlant::Normal,
                gtk::cairo::FontWeight::Normal,
            );
        }
        cr.move_to(bx + 10.0, by + 20.0 + 18.0 * k as f64);
        let _ = cr.show_text(l);
    }
}

/// One funnel as a card: its name and overall conversion, then a bar per step narrowing like a
/// funnel, joined by the share that went on, with the biggest loss marked.
/// Robux spent in the game: today, the last 24 h and 7 days, and what sells.
fn robux_view(r: &live::Robux) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.add_css_class("card");
    card.add_css_class("rv-tile");
    card.add_css_class("rv-robux");
    card.set_tooltip_text(Some(tr!(
        "Robux players spent, counted live by the game's Live module. You get about 70 % of it. Click to see \
         its chart over time."
    )));
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let name = gtk::Label::new(Some(tr!("Robux")));
    name.add_css_class("heading");
    name.set_xalign(0.0);
    name.set_hexpand(true);
    head.append(&name);
    let live_pill = gtk::Label::new(Some(tr!("live")));
    live_pill.add_css_class("rv-live-pill");
    head.append(&live_pill);
    card.append(&head);
    let amount = |v: i64| format!("R$ {}", fmt_value(Unit::Amount, v as f64));
    // Today, big.
    let today = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let big = gtk::Label::new(Some(&amount(r.today)));
    big.add_css_class("title-1");
    big.add_css_class("rv-robux-big");
    big.set_valign(gtk::Align::Baseline);
    today.append(&big);
    let sub = gtk::Label::new(Some(&tr!(
        "today · ≈ {v} for you",
        v = amount(live::Robux::earned(r.today))
    )));
    sub.add_css_class("dim-label");
    sub.set_valign(gtk::Align::Baseline);
    sub.set_xalign(0.0);
    sub.set_wrap(true);
    today.append(&sub);
    card.append(&today);
    // Small tiles.
    let tiles = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    tiles.set_homogeneous(true);
    let buyers = if r.players_today > 0 {
        format!(
            "{} · {:.1} %",
            r.buyers_today,
            r.buyers_today as f64 * 100.0 / r.players_today as f64
        )
    } else {
        r.buyers_today.to_string()
    };
    for (label, value) in [
        (tr!("Last 24 h"), amount(r.last_24h)),
        (tr!("7 days"), amount(r.last_7d)),
        (tr!("Buyers today"), buyers),
    ] {
        let t = gtk::Box::new(gtk::Orientation::Vertical, 0);
        t.add_css_class("rv-robux-mini");
        let v = gtk::Label::new(Some(&value));
        v.add_css_class("heading");
        v.add_css_class("numeric");
        v.set_xalign(0.0);
        let l = gtk::Label::new(Some(label));
        l.add_css_class("caption");
        l.set_xalign(0.0);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        t.append(&v);
        t.append(&l);
        tiles.append(&t);
    }
    card.append(&tiles);
    if r.items.is_empty() {
        let hint = gtk::Label::new(Some(if r.since.is_none() {
            tr!(
                "No purchase seen yet. Game passes are counted as soon as the game runs Live module v4 (RoVibe \
                 updates it at start). For developer products, ask an agent to wrap ProcessReceipt with \
                 Live.purchases."
            )
        } else {
            tr!("Nothing sold in the last 7 days.")
        }));
        hint.add_css_class("caption");
        hint.add_css_class("dim-label");
        hint.set_wrap(true);
        hint.set_xalign(0.0);
        card.append(&hint);
    } else {
        let l = gtk::Label::new(Some(tr!("Best sellers · 7 days")));
        l.add_css_class("caption-heading");
        l.set_xalign(0.0);
        card.append(&l);
        for i in r.items.iter().take(4) {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let kind = gtk::Label::new(Some(if i.kind == "pass" {
                tr!("pass")
            } else {
                tr!("product")
            }));
            kind.add_css_class("rv-robux-kind");
            row.append(&kind);
            let n = gtk::Label::new(Some(&i.name));
            n.set_xalign(0.0);
            n.set_hexpand(true);
            n.set_ellipsize(gtk::pango::EllipsizeMode::End);
            row.append(&n);
            let c = gtk::Label::new(Some(&format!("×{}", i.purchases)));
            c.add_css_class("dim-label");
            c.add_css_class("numeric");
            row.append(&c);
            let v = gtk::Label::new(Some(&amount(i.robux)));
            v.add_css_class("numeric");
            v.set_width_chars(9);
            v.set_xalign(1.0);
            row.append(&v);
            card.append(&row);
        }
    }
    card
}

fn funnel_view(f: &live::Funnel) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    card.add_css_class("card");
    card.add_css_class("rv-tile");
    card.add_css_class("rv-funnel");
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let name = gtk::Label::new(Some(&f.name));
    name.add_css_class("heading");
    name.set_xalign(0.0);
    name.set_hexpand(true);
    head.append(&name);
    let first = f.steps.first().map_or(0, |s| s.count);
    let last = f.steps.last().map_or(0, |s| s.count);
    if f.steps.len() > 1 && first > 0 {
        let conv = gtk::Label::new(Some(&tr!(
            "{pct} reach the end",
            pct = format!("{:.1} %", last as f64 * 100.0 / first as f64)
        )));
        conv.add_css_class("rv-funnel-conversion");
        head.append(&conv);
    }
    card.append(&head);
    // Where most are lost, between two steps.
    let worst = f
        .steps
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w[0].count > 0)
        .map(|(i, w)| (i + 1, 1.0 - w[1].count as f64 / w[0].count as f64))
        .filter(|(_, loss)| *loss > 0.0)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i);
    let steps: Vec<(String, i64)> = f
        .steps
        .iter()
        .map(|s| {
            let label = if s.label.is_empty() {
                tr!("Step {n}", n = s.step)
            } else {
                s.label.clone()
            };
            (label, s.count)
        })
        .collect();
    let area = gtk::DrawingArea::new();
    let row_h = 30.0;
    let gap = 14.0;
    area.set_content_height((steps.len() as f64 * (row_h + gap)) as i32);
    area.set_hexpand(true);
    area.set_draw_func(move |a, cr, w, _h| {
        let fg = a.color();
        let (fr, fgc, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
        let w = w as f64;
        let label_w = (w * 0.30).clamp(90.0, 200.0);
        let num_w = 150.0;
        let (x0, x1) = (label_w + 10.0, w - num_w - 6.0);
        if x1 - x0 < 30.0 {
            return;
        }
        let cx = (x0 + x1) / 2.0;
        let full = x1 - x0;
        let top_count = steps.first().map_or(1, |s| s.1).max(1) as f64;
        let n = steps.len().max(1);
        let colour = |i: usize| {
            let t = if n > 1 {
                i as f64 / (n - 1) as f64
            } else {
                0.0
            };
            (
                FUNNEL_FROM.0 + (FUNNEL_TO.0 - FUNNEL_FROM.0) * t,
                FUNNEL_FROM.1 + (FUNNEL_TO.1 - FUNNEL_FROM.1) * t,
                FUNNEL_FROM.2 + (FUNNEL_TO.2 - FUNNEL_FROM.2) * t,
            )
        };
        let width = |c: i64| (full * c as f64 / top_count).max(6.0);
        cr.select_font_face(
            "Sans",
            gtk::cairo::FontSlant::Normal,
            gtk::cairo::FontWeight::Normal,
        );
        for (i, (label, count)) in steps.iter().enumerate() {
            let y = gap / 2.0 + i as f64 * (row_h + gap);
            let bw = width(*count);
            // Joint from the step before: what went on.
            if i > 0 {
                let pw = width(steps[i - 1].1);
                let py = y - gap;
                let lost = Some(i) == worst;
                if lost {
                    cr.set_source_rgba(0.90, 0.28, 0.30, 0.22);
                } else {
                    rgb(cr, colour(i), 0.16);
                }
                cr.move_to(cx - pw / 2.0, py);
                cr.line_to(cx + pw / 2.0, py);
                cr.line_to(cx + bw / 2.0, y);
                cr.line_to(cx - bw / 2.0, y);
                cr.close_path();
                let _ = cr.fill();
            }
            // The bar.
            let c = colour(i);
            let grad = gtk::cairo::LinearGradient::new(cx - bw / 2.0, 0.0, cx + bw / 2.0, 0.0);
            grad.add_color_stop_rgba(0.0, c.0, c.1, c.2, 0.85);
            grad.add_color_stop_rgba(0.5, c.0, c.1, c.2, 1.0);
            grad.add_color_stop_rgba(1.0, c.0, c.1, c.2, 0.85);
            rounded(cr, cx - bw / 2.0, y, bw, row_h, 7.0);
            let _ = cr.set_source(&grad);
            let _ = cr.fill();
            // Share of the first step, inside the bar when it fits.
            let share = *count as f64 * 100.0 / top_count;
            let inside = format!("{share:.0} %");
            cr.set_font_size(12.0);
            cr.select_font_face(
                "Sans",
                gtk::cairo::FontSlant::Normal,
                gtk::cairo::FontWeight::Bold,
            );
            if let Ok(e) = cr.text_extents(&inside) {
                if e.width() + 12.0 < bw {
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
                    cr.move_to(cx - e.width() / 2.0, y + row_h / 2.0 + 4.5);
                    let _ = cr.show_text(&inside);
                }
            }
            // Its name, on the left.
            cr.select_font_face(
                "Sans",
                gtk::cairo::FontSlant::Normal,
                gtk::cairo::FontWeight::Normal,
            );
            cr.set_font_size(12.0);
            cr.set_source_rgba(fr, fgc, fb, 0.9);
            let mut name = format!("{}. {label}", i + 1);
            while name.chars().count() > 3
                && cr
                    .text_extents(&name)
                    .is_ok_and(|e| e.width() > label_w - 4.0)
            {
                name.pop();
                name.pop();
                name.push('…');
            }
            cr.move_to(2.0, y + row_h / 2.0 + 4.5);
            let _ = cr.show_text(&name);
            // Its count, and the loss from the step before, on the right.
            cr.select_font_face(
                "Sans",
                gtk::cairo::FontSlant::Normal,
                gtk::cairo::FontWeight::Bold,
            );
            cr.set_source_rgba(fr, fgc, fb, 0.95);
            cr.move_to(x1 + 12.0, y + row_h / 2.0 - 1.0);
            let _ = cr.show_text(&count.to_string());
            if i > 0 && steps[i - 1].1 > 0 {
                let loss = 100.0 - *count as f64 * 100.0 / steps[i - 1].1 as f64;
                cr.select_font_face(
                    "Sans",
                    gtk::cairo::FontSlant::Normal,
                    gtk::cairo::FontWeight::Normal,
                );
                cr.set_font_size(10.5);
                if Some(i) == worst {
                    cr.set_source_rgba(0.90, 0.28, 0.30, 1.0);
                } else {
                    cr.set_source_rgba(fr, fgc, fb, 0.55);
                }
                cr.move_to(x1 + 12.0, y + row_h / 2.0 + 12.0);
                let text = if Some(i) == worst {
                    tr!("▼ −{loss} % (most lost)", loss = format!("{loss:.0}"))
                } else {
                    format!("−{loss:.0} %")
                };
                let _ = cr.show_text(&text);
            }
        }
    });
    card.append(&area);
    card
}
