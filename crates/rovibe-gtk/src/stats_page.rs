//! "Stats" page (plan §7): per game, tiles with 7- and 28-day averages and their change, a line chart
//! of any series with its annotations (publishes, updates…), the funnels, and an overview comparing
//! every game. Fetching runs `rovibe stats fetch` in the background; the analytics key is stored
//! through `rovibe_core::secrets` (desktop keyring when there is one).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use rovibe_core::games::{self, Game};
use rovibe_core::stats::{self, Annotation, DEFS, Def, Series, Unit};
use rovibe_core::util::now;

use gtk::glib;
use rovibe_core::live;

use crate::dialogs::Shared;
use crate::studio_page::run_rovibe;

const PERIODS: [(u32, &str); 3] = [
    (28, tr_noop!("28 days")),
    (90, tr_noop!("90 days")),
    (365, tr_noop!("1 year")),
];
const COLORS: [(f64, f64, f64); 6] = [
    (0.38, 0.63, 0.92),
    (0.97, 0.66, 0.30),
    (0.45, 0.82, 0.55),
    (0.86, 0.45, 0.80),
    (0.95, 0.40, 0.38),
    (0.65, 0.65, 0.70),
];

fn today() -> String {
    stats::day_of(now())
}

/// Lower is better for these (the change is coloured the other way).
fn lower_is_better(key: &str) -> bool {
    key == "bounce"
}

struct Chart {
    def: &'static Def,
    series: Vec<Series>,
    from: String,
    days: u32,
    annotations: Vec<Annotation>,
    fractions: bool,
}

pub struct StatsPage {
    pub root: gtk::Widget,
    ctx: Shared,
    toast: Rc<dyn Fn(&str)>,
    game: gtk::DropDown,
    game_model: gtk::StringList,
    slugs: RefCell<Vec<String>>,
    period: gtk::DropDown,
    status: gtk::Label,
    banner: adw::Banner,
    body: gtk::Box,
    chart_def: Cell<usize>,
    sidebar_game: RefCell<Option<String>>,
    chart: Rc<RefCell<Option<Chart>>>,
    hover: Rc<Cell<Option<f64>>>,
    stale: Cell<bool>,
    filling: Cell<bool>,
    env_name: RefCell<Option<String>>,
    fetching: Cell<bool>,
    fetch_btn: gtk::Button,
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
}

impl StatsPage {
    pub fn new(
        ctx: Shared,
        toast: Rc<dyn Fn(&str)>,
        ask_agent: Rc<dyn Fn(String, String)>,
    ) -> Rc<StatsPage> {
        let game_model = gtk::StringList::new(&[tr!("All games")]);
        let game = gtk::DropDown::builder().model(&game_model).build();
        let period = gtk::DropDown::from_strings(&PERIODS.map(|p| rovibe_core::i18n::tr(p.1)));
        let status = gtk::Label::new(None);
        status.add_css_class("dim-label");
        status.set_hexpand(true);
        status.set_xalign(0.0);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let fetch_btn = gtk::Button::with_label(tr!("Fetch now"));
        fetch_btn.set_tooltip_text(Some(tr!(
            "Get the last days from Roblox (also done once a day)"
        )));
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
        for w in [
            game.upcast_ref::<gtk::Widget>(),
            period.upcast_ref(),
            status.upcast_ref(),
            instrument.upcast_ref(),
            annotate.upcast_ref(),
            fetch_btn.upcast_ref(),
        ] {
            bar.append(w);
        }
        let banner = adw::Banner::builder()
            .title(tr!(
                "No analytics key yet: RoVibe cannot read your games' stats"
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
            period,
            status,
            banner,
            body,
            chart_def: Cell::new(0),
            sidebar_game: RefCell::default(),
            chart: Rc::new(RefCell::new(None)),
            hover: Rc::new(Cell::new(None)),
            stale: Cell::new(true),
            filling: Cell::new(false),
            env_name: RefCell::new(None),
            fetching: Cell::new(false),
            fetch_btn: fetch_btn.clone(),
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
        page.period.connect_selected_notify(move |_| p.reload());
        let p = page.clone();
        fetch_btn.connect_clicked(move |_| p.fetch(false));
        let p = page.clone();
        annotate.connect_clicked(move |_| p.annotate_dialog());
        let p = page.clone();
        instrument.connect_clicked(move |b| p.instrument(b));
        let p = page.clone();
        page.banner.connect_button_clicked(move |_| p.key_dialog());
        page
    }

    fn days(&self) -> u32 {
        PERIODS[(self.period.selected() as usize).min(PERIODS.len() - 1)].0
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
            .map(|n| games::list(&self.ctx.borrow().db, Some(n)).unwrap_or_default())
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
            .map(|n| games::list(&self.ctx.borrow().db, Some(n)).unwrap_or_default())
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
        rovibe_core::secrets::get(&self.ctx.borrow().paths, "analytics")
            .ok()
            .flatten()
            .is_some()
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
        match self.selected() {
            Some(g) => self.show_game(&g),
            None => self.show_overview(),
        }
    }

    fn fetch_status(&self, g: &Game) -> String {
        if g.universe_id.is_none() {
            return tr!("No universe id yet (game settings, or rovibe game edit --universe)")
                .into();
        }
        match stats::last_fetch(&self.ctx.borrow().db, g.id)
            .ok()
            .flatten()
        {
            Some(f) if f.errors.is_empty() => tr!("Fetched {v1}", v1 = crate::app::ago(f.at)),
            Some(f) if f.points == 0 => tr!(
                "Fetch failed {v1}: {v2}",
                v1 = crate::app::ago(f.at),
                v2 = f.errors.values().next().cloned().unwrap_or_default()
            ),
            Some(f) => tr!(
                "Fetched {v1} · {errors} series failed: {v3}",
                v1 = crate::app::ago(f.at),
                errors = f.errors.len(),
                v3 = f.errors.values().next().cloned().unwrap_or_default()
            ),
            None => tr!("Never fetched").into(),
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
            .map(|n| games::list(&self.ctx.borrow().db, Some(n)).unwrap_or_default())
            .unwrap_or_default();
        if list.is_empty() {
            self.body.append(
                &adw::StatusPage::builder()
                    .icon_name("x-office-spreadsheet-symbolic")
                    .title(tr!("Game stats"))
                    .description(tr!(
                        "Add a game with its universe id to see its Roblox analytics here."
                    ))
                    .vexpand(true)
                    .build(),
            );
            return;
        }
        let keys = ["dau", "d1", "d7", "playtime", "session", "revenue"];
        let grid = gtk::Grid::builder()
            .column_spacing(24)
            .row_spacing(8)
            .build();
        grid.add_css_class("rv-stats-overview");
        let head = |t: &str, c: i32| {
            let l = gtk::Label::new(Some(t));
            l.add_css_class("dim-label");
            l.set_xalign(if c == 0 { 0.0 } else { 1.0 });
            grid.attach(&l, c, 0, 1, 1);
        };
        head(tr!("Game (7-day averages)"), 0);
        for (i, k) in keys.iter().enumerate() {
            head(
                stats::def(k)
                    .map(|d| rovibe_core::i18n::tr(d.label))
                    .unwrap_or(k),
                i as i32 + 1,
            );
        }
        let t = today();
        for (r, g) in list.iter().enumerate() {
            let r = r as i32 + 1;
            let name = gtk::Button::with_label(&g.name);
            name.add_css_class("flat");
            name.set_halign(gtk::Align::Start);
            name.set_tooltip_text(Some(&self.fetch_status(g)));
            let me = self.clone();
            let slug = g.slug.clone();
            name.connect_clicked(move |_| me.set_game(Some(&slug)));
            grid.attach(&name, 0, r, 1, 1);
            let tiles = stats::tiles(&self.ctx.borrow().db, g.id, &t).unwrap_or_default();
            for (i, k) in keys.iter().enumerate() {
                let txt = tiles
                    .iter()
                    .find(|x| x.key == *k)
                    .and_then(|x| {
                        x.avg7.map(|v| {
                            let mut s = stats::format_value(x.unit, v, x.fractions);
                            if let Some(d) = x.delta7 {
                                s.push_str(&format!("  {d:+.0} %"));
                            }
                            s
                        })
                    })
                    .unwrap_or_else(|| "–".into());
                let l = gtk::Label::new(Some(&txt));
                l.set_xalign(1.0);
                grid.attach(&l, i as i32 + 1, r, 1, 1);
            }
        }
        self.body.append(&grid);
    }

    // ---------------------------------------------------------------------------------------------
    // One game

    fn show_game(self: &Rc<Self>, g: &Game) {
        let st = self.fetch_status(g);
        self.status.set_text(&st);
        self.status.set_tooltip_text(Some(&st));
        let added = {
            let ctx = self.ctx.borrow();
            rovibe_core::instrument::installed(&ctx.config, g)
        };
        match added {
            Some(dir) => {
                self.instrument_btn.set_label(tr!("Stats module ✓"));
                self.instrument_btn.set_tooltip_text(Some(&tr!("The game has the RoVibe Stats module ({dir}). Click to restore missing files and refresh the agents' skill", dir = dir.display())));
            }
            None => {
                self.instrument_btn.set_label(tr!("Add Stats module"));
                self.instrument_btn.set_tooltip_text(Some(
                    tr!("Add the RoVibe Stats module to the game's code, so its own events, funnels and currency are measured"),
                ));
            }
        }
        let live = gtk::Box::new(gtk::Orientation::Vertical, 8);
        self.body.append(&live);
        *self.live_box.borrow_mut() = Some((live, g.clone()));
        self.refresh_live();
        let daily = gtk::Label::new(Some(tr!("Roblox analytics (daily)")));
        daily.add_css_class("heading");
        daily.set_xalign(0.0);
        daily.set_margin_top(8);
        self.body.append(&daily);

        let t = today();
        let tiles = stats::tiles(&self.ctx.borrow().db, g.id, &t).unwrap_or_default();
        let flow = gtk::FlowBox::new();
        flow.set_selection_mode(gtk::SelectionMode::None);
        flow.set_max_children_per_line(5);
        flow.set_min_children_per_line(2);
        flow.set_column_spacing(12);
        flow.set_row_spacing(12);
        flow.set_homogeneous(true);
        for tile in &tiles {
            let card = gtk::Box::new(gtk::Orientation::Vertical, 2);
            card.add_css_class("card");
            card.add_css_class("rv-tile");
            let l = gtk::Label::new(Some(rovibe_core::i18n::tr(tile.label)));
            l.add_css_class("dim-label");
            l.set_xalign(0.0);
            let v = gtk::Label::new(Some(
                &tile
                    .avg7
                    .map(|v| stats::format_value(tile.unit, v, tile.fractions))
                    .unwrap_or_else(|| "–".into()),
            ));
            v.add_css_class("title-1");
            v.set_xalign(0.0);
            let delta = |d: Option<f64>, span: &str| match d {
                Some(x) => {
                    let good = (x >= 0.0) != lower_is_better(tile.key);
                    format!(
                        "{span} <span foreground=\"{}\">{:+.0} %</span>",
                        if x.abs() < 0.5 {
                            "#999999"
                        } else if good {
                            "#57e389"
                        } else {
                            "#ff7b63"
                        },
                        x
                    )
                }
                None => String::new(),
            };
            let d = gtk::Label::new(None);
            d.set_markup(&[delta(tile.delta7, "7 d"), delta(tile.delta28, "28 d")].join("   "));
            d.set_tooltip_text(Some(tr!(
                "Average of the last 7 (28) days against the 7 (28) days before"
            )));
            d.add_css_class("caption");
            d.set_xalign(0.0);
            let last = gtk::Label::new(Some(&match &tile.last {
                Some(p) => tr!(
                    "7-day avg · {v1}: {v2}{v3}",
                    v1 = &p.day[5..],
                    v2 = p
                        .value
                        .map(|x| stats::format_value(tile.unit, x, tile.fractions))
                        .unwrap_or_default(),
                    v3 = match p.status.as_deref() {
                        Some("Projected") => tr!(" (estimate)"),
                        Some("NotStatisticallySignificant") => tr!(" (too few players)"),
                        _ => "",
                    }
                ),
                None => tr!("no data yet").into(),
            }));
            last.add_css_class("caption");
            last.add_css_class("dim-label");
            last.set_xalign(0.0);
            for w in [&l, &v, &d, &last] {
                card.append(w);
            }
            card.set_tooltip_text(Some(rovibe_core::i18n::tr(tile.help)));
            let click = gtk::GestureClick::new();
            let me = self.clone();
            let key = tile.key;
            click.connect_released(move |_, _, _, _| {
                if let Some(i) = DEFS
                    .iter()
                    .filter(|d| !d.snapshot)
                    .position(|d| d.key == key)
                {
                    me.chart_def.set(i);
                    me.reload();
                }
            });
            card.add_controller(click);
            flow.insert(&card, -1);
        }
        self.body.append(&flow);

        // Chart of one series, with its annotations.
        let defs: Vec<&'static Def> = DEFS.iter().filter(|d| !d.snapshot).collect();
        let names: Vec<&str> = defs
            .iter()
            .map(|d| rovibe_core::i18n::tr(d.label))
            .collect();
        let pick = gtk::DropDown::from_strings(&names);
        let idx = self.chart_def.get().min(defs.len() - 1);
        pick.set_selected(idx as u32);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let ht = gtk::Label::new(Some(tr!("Chart")));
        ht.add_css_class("heading");
        head.append(&ht);
        head.append(&pick);
        let help = gtk::Label::new(Some(rovibe_core::i18n::tr(defs[idx].help)));
        help.add_css_class("dim-label");
        help.set_ellipsize(gtk::pango::EllipsizeMode::End);
        head.append(&help);
        self.body.append(&head);
        let me = self.clone();
        pick.connect_selected_notify(move |p| {
            me.chart_def.set(p.selected() as usize);
            me.reload();
        });
        let def = defs[idx];
        let days = self.days();
        let from = stats::add_days(&t, -(days as i64)).unwrap_or_default();
        let mut series = stats::series(&self.ctx.borrow().db, g.id, def, &from).unwrap_or_default();
        // Breakdowns: the biggest five series.
        series.sort_by(|a, b| {
            let s = |x: &Series| x.points.iter().filter_map(|p| p.value).sum::<f64>();
            s(b).total_cmp(&s(a))
        });
        series.truncate(5);
        let all: Vec<_> = series.iter().flat_map(|s| s.points.clone()).collect();
        let annotations = {
            let ctx = self.ctx.borrow();
            stats::annotations(&ctx.db, &ctx.config, g, &from).unwrap_or_default()
        };
        let empty = series.is_empty();
        *self.chart.borrow_mut() = Some(Chart {
            def,
            series,
            from,
            days,
            annotations: annotations.clone(),
            fractions: stats::rates_are_fractions(&all),
        });
        if empty {
            let l = gtk::Label::new(Some(if def.breakdown.contains(&"CustomEventName") {
                tr!(
                    "No events yet: the game logs its own events through the RoVibe Stats module (button above), \
                 and Roblox shows them a day after a published session."
                )
            } else {
                tr!("No values stored for this period yet.")
            }));
            l.add_css_class("dim-label");
            l.set_wrap(true);
            l.set_xalign(0.0);
            self.body.append(&l);
        } else {
            self.body.append(&self.chart_view());
        }

        // Funnels (snapshot of the last 28 days).
        if let Some(fd) = stats::def("funnels") {
            let snap = stats::series(
                &self.ctx.borrow().db,
                g.id,
                fd,
                &stats::add_days(&t, -7).unwrap_or_default(),
            )
            .unwrap_or_default();
            if !snap.is_empty() {
                let l = gtk::Label::new(Some(tr!("Funnels (last 28 days)")));
                l.add_css_class("heading");
                l.set_xalign(0.0);
                self.body.append(&l);
                let mut rows: Vec<(String, String, f64)> = snap
                    .iter()
                    .filter_map(|s| {
                        let mut name = String::new();
                        let mut step = String::new();
                        for kv in s.breakdown.split(';') {
                            match kv.split_once('=') {
                                Some(("FunnelName", v)) => name = v.into(),
                                Some(("FunnelStep", v)) => step = v.into(),
                                _ => {}
                            }
                        }
                        let v = s.points.last()?.value?;
                        Some((name, step, v))
                    })
                    .collect();
                rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
                let fr = rows.iter().all(|r| r.2.abs() <= 1.0);
                let grid = gtk::Grid::builder()
                    .column_spacing(12)
                    .row_spacing(4)
                    .build();
                for (i, (name, step, v)) in rows.iter().enumerate() {
                    let pct = stats::as_percent(*v, fr);
                    let a = gtk::Label::new(Some(&format!("{name} · {step}")));
                    a.set_xalign(0.0);
                    let bar = gtk::LevelBar::for_interval(0.0, 100.0);
                    bar.set_value(pct.clamp(0.0, 100.0));
                    bar.set_hexpand(true);
                    bar.set_valign(gtk::Align::Center);
                    let b = gtk::Label::new(Some(&format!("{pct:.0} %")));
                    grid.attach(&a, 0, i as i32, 1, 1);
                    grid.attach(&bar, 1, i as i32, 1, 1);
                    grid.attach(&b, 2, i as i32, 1, 1);
                }
                self.body.append(&grid);
            }
        }

        // Annotations of the period.
        if !annotations.is_empty() {
            let l = gtk::Label::new(Some(tr!("Annotations")));
            l.add_css_class("heading");
            l.set_xalign(0.0);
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

    fn chart_view(self: &Rc<Self>) -> gtk::DrawingArea {
        let area = gtk::DrawingArea::new();
        area.set_content_height(280);
        area.set_hexpand(true);
        area.add_css_class("rv-chart");
        let chart = self.chart.clone();
        let hover = self.hover.clone();
        area.set_draw_func(move |a, cr, w, h| {
            let c = chart.borrow();
            let Some(c) = c.as_ref() else { return };
            let fg = a.color();
            let (fr, fgc, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
            let (left, right, top, bottom) = (56.0, 12.0, 22.0, 26.0);
            let (pw, ph) = (w as f64 - left - right, h as f64 - top - bottom);
            if pw <= 10.0 || ph <= 10.0 {
                return;
            }
            let start = stats::parse_day(&c.from).unwrap_or(0) / 86400;
            let n = c.days.max(1) as f64;
            let x_of = |day: &str| {
                let d = stats::parse_day(day).unwrap_or(0) / 86400 - start;
                left + (d as f64 / n) * pw
            };
            let val = |v: f64| match c.def.unit {
                Unit::Rate => stats::as_percent(v, c.fractions),
                _ => v,
            };
            let max = c
                .series
                .iter()
                .flat_map(|s| s.points.iter().filter_map(|p| p.value.map(val)))
                .fold(0.0f64, f64::max)
                .max(1e-9);
            // Four grid steps of a round size (1, 2, 2.5 or 5 × 10^k) that hold the biggest value.
            let step = {
                let raw = max / 4.0;
                let p = 10f64.powf(raw.log10().floor());
                [1.0, 2.0, 2.5, 5.0, 10.0]
                    .iter()
                    .map(|m| m * p)
                    .find(|s| s * 4.0 >= max)
                    .unwrap_or(10.0 * p)
            };
            let max = step * 4.0;
            let decimals = if step >= 1.0 {
                0
            } else {
                (-step.log10().floor()) as usize + 1
            };
            let y_of = |v: f64| top + ph - (val(v) / max) * ph;
            // Grid and labels.
            cr.set_font_size(10.0);
            for i in 0..=4 {
                let y = top + ph * i as f64 / 4.0;
                cr.set_source_rgba(fr, fgc, fb, 0.08);
                cr.move_to(left, y);
                cr.line_to(left + pw, y);
                let _ = cr.stroke();
                let v = max * (4 - i) as f64 / 4.0;
                let label = match c.def.unit {
                    Unit::Rate => format!("{v:.decimals$} %"),
                    Unit::Minutes => tr!("{v} min", v = format!("{:.decimals$}", v)),
                    _ if v >= 10_000.0 => format!("{}k", v / 1000.0),
                    _ => format!("{v:.decimals$}"),
                };
                cr.set_source_rgba(fr, fgc, fb, 0.5);
                cr.move_to(4.0, y + 3.0);
                let _ = cr.show_text(&label);
            }
            for (i, d) in [0.0, 0.5, 1.0].iter().enumerate() {
                let day = stats::day_of((start + (n * d) as i64) * 86400);
                let x = left + pw * d
                    - if i == 2 {
                        60.0
                    } else if i == 1 {
                        30.0
                    } else {
                        0.0
                    };
                cr.move_to(x, h as f64 - 8.0);
                let _ = cr.show_text(&day);
            }
            // Annotations: dashed vertical lines with their kind.
            for an in &c.annotations {
                let x = x_of(&an.day);
                if x < left || x > left + pw {
                    continue;
                }
                cr.set_source_rgba(0.97, 0.78, 0.30, 0.8);
                cr.set_dash(&[4.0, 3.0], 0.0);
                cr.move_to(x, top);
                cr.line_to(x, top + ph);
                let _ = cr.stroke();
                cr.set_dash(&[], 0.0);
                cr.move_to(x + 3.0, top - 6.0);
                let mut label: String = an.text.chars().take(28).collect();
                if an.text.chars().count() > 28 {
                    label.push('…');
                }
                let _ = cr.show_text(&label);
            }
            // Series: line, then dots (hollow = estimate, grey = too few players).
            for (si, s) in c.series.iter().enumerate() {
                let (r, g, b) = COLORS[si % COLORS.len()];
                cr.set_source_rgb(r, g, b);
                cr.set_line_width(2.0);
                let mut first = true;
                let mut prev: Option<i64> = None;
                for p in &s.points {
                    let Some(v) = p.value else {
                        first = true;
                        continue;
                    };
                    // A day Roblox has no value for breaks the line (no straight line across a gap).
                    let day = stats::parse_day(&p.day).unwrap_or(0) / 86400;
                    if prev.is_some_and(|d| day - d > 1) {
                        first = true;
                    }
                    prev = Some(day);
                    let (x, y) = (x_of(&p.day), y_of(v));
                    if first {
                        cr.move_to(x, y);
                        first = false;
                    } else {
                        cr.line_to(x, y);
                    }
                }
                let _ = cr.stroke();
                for p in &s.points {
                    let Some(v) = p.value else { continue };
                    let (x, y) = (x_of(&p.day), y_of(v));
                    cr.arc(x, y, 3.0, 0.0, std::f64::consts::TAU);
                    match p.status.as_deref() {
                        Some("Projected") => {
                            cr.set_source_rgb(r, g, b);
                            cr.set_line_width(1.5);
                            let _ = cr.stroke();
                        }
                        Some("NotStatisticallySignificant") => {
                            cr.set_source_rgba(0.6, 0.6, 0.6, 0.9);
                            let _ = cr.fill();
                        }
                        _ => {
                            cr.set_source_rgb(r, g, b);
                            let _ = cr.fill();
                        }
                    }
                }
                // Legend for breakdowns.
                if !s.breakdown.is_empty() {
                    let name = s
                        .breakdown
                        .split(';')
                        .map(|kv| kv.split_once('=').map_or(kv, |x| x.1))
                        .collect::<Vec<_>>()
                        .join(" · ");
                    cr.set_source_rgb(r, g, b);
                    let lx = left + 8.0 + (si as f64) * (pw / 5.0);
                    cr.move_to(lx, top + 12.0);
                    let _ = cr.show_text(&name.chars().take(22).collect::<String>());
                }
            }
            // Hover: the day under the pointer and its values.
            if let Some(hx) = hover.get() {
                if hx >= left && hx <= left + pw {
                    let d = ((hx - left) / pw * n).round() as i64;
                    let day = stats::day_of((start + d) * 86400);
                    let x = x_of(&day);
                    cr.set_source_rgba(fr, fgc, fb, 0.35);
                    cr.set_line_width(1.0);
                    cr.move_to(x, top);
                    cr.line_to(x, top + ph);
                    let _ = cr.stroke();
                    let mut lines = vec![day.clone()];
                    for s in &c.series {
                        if let Some(p) = s.points.iter().find(|p| p.day == day) {
                            if let Some(v) = p.value {
                                let name = s
                                    .breakdown
                                    .split(';')
                                    .map(|kv| kv.split_once('=').map_or(kv, |x| x.1))
                                    .collect::<Vec<_>>()
                                    .join(" · ");
                                lines.push(format!(
                                    "{}{}{}",
                                    if name.is_empty() {
                                        String::new()
                                    } else {
                                        format!("{name}: ")
                                    },
                                    stats::format_value(c.def.unit, v, c.fractions),
                                    match p.status.as_deref() {
                                        Some("Projected") => tr!(" (estimate)"),
                                        Some("NotStatisticallySignificant") =>
                                            tr!(" (too few players)"),
                                        _ => "",
                                    }
                                ));
                            }
                        }
                    }
                    for an in c.annotations.iter().filter(|a| a.day == day) {
                        lines.push(format!("{}: {}", an.kind, an.text));
                    }
                    let bx = if x + 190.0 > w as f64 {
                        x - 196.0
                    } else {
                        x + 6.0
                    };
                    cr.set_source_rgba(0.1, 0.1, 0.12, 0.92);
                    cr.rectangle(bx, top + 4.0, 190.0, 8.0 + 14.0 * lines.len() as f64);
                    let _ = cr.fill();
                    cr.set_source_rgb(0.95, 0.95, 0.95);
                    for (i, l) in lines.iter().enumerate() {
                        cr.move_to(bx + 6.0, top + 18.0 + 14.0 * i as f64);
                        let _ = cr.show_text(&l.chars().take(32).collect::<String>());
                    }
                }
            }
        });
        let motion = gtk::EventControllerMotion::new();
        let (hv, ar) = (self.hover.clone(), area.clone());
        motion.connect_motion(move |_, x, _| {
            hv.set(Some(x));
            ar.queue_draw();
        });
        let (hv, ar) = (self.hover.clone(), area.clone());
        motion.connect_leave(move |_| {
            hv.set(None);
            ar.queue_draw();
        });
        area.add_controller(motion);
        area
    }

    // ---------------------------------------------------------------------------------------------
    // Actions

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
        let has_universe = games::list(&self.ctx.borrow().db, None)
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
        title.add_css_class("heading");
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
        let has_key = live::key(&self.ctx.borrow().paths).ok().flatten().is_some();
        let text = if g.universe_id.is_none() {
            tr!("needs the game's universe id").to_string()
        } else if !has_key {
            tr!(
                "needs a key: add the live permissions to your analytics key, or set a « live » key (menu › API keys…). Needed: {v1}",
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
            "Starts an agent on this game that reads its live stats (7 days and today), Roblox's analytics and the \
             game's design documents, explains what holds the game back in Roblox's recommendations and proposes \
             the best improvements. It changes nothing until you choose."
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
                Ok(p) => self.live_period(&bx, g.id, &p),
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
        // (label, value, under it, help, graded key)
        let tiles: Vec<LiveTile> = vec![
            (
                tr!("Online now"),
                s.online.to_string(),
                if s.servers == 1 {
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
                tr!("Players on the game's servers right now (each server reports every 10 s)"),
                None,
            ),
            (
                tr!("Players today"),
                s.players_today.to_string(),
                tr!(
                    "{new_today} new · {sessions_today} sessions",
                    new_today = s.new_today,
                    sessions_today = s.sessions_today
                ),
                tr!(
                    "Players who played since midnight (local time); new = first session RoVibe knows of"
                ),
                None,
            ),
            (
                tr!("Average playtime"),
                live::duration(s.playtime_per_player_s),
                tr!(
                    "per player today · {players_today} players",
                    players_today = s.players_today
                ),
                tr!(
                    "Time played today per player, all their sessions together (Roblox's « playtime per user », \
                 a key signal of its recommendations, counted up to 60 min a day)"
                ),
                Some("playtime"),
            ),
            (
                tr!("Average session"),
                live::duration(s.avg_session_s),
                tr!(
                    "{sessions_today} sessions today",
                    sessions_today = s.sessions_today
                ),
                tr!(
                    "Average length of one session (join to leave), over today's finished sessions"
                ),
                Some("session"),
            ),
            (
                tr!("Bounce"),
                pct(s.bounce),
                tr!(
                    "{bounced} of {bounce_base} new players",
                    bounced = s.bounced,
                    bounce_base = s.bounce_base
                ),
                tr!(
                    "Share of today's new players whose first session lasted less than 60 seconds (Roblox's \
                 « first-play bounce », a negative signal of its recommendations)"
                ),
                Some("bounce"),
            ),
            (
                tr!("D1 (so far)"),
                ret(&s.d1_today),
                tr!(
                    "{returned}/{cohort} · full day {v3}",
                    returned = s.d1_today.returned,
                    cohort = s.d1_today.cohort,
                    v3 = ret(&s.d1)
                ),
                tr!(
                    "Yesterday's new players who came back today; full day = the day before yesterday's, back yesterday"
                ),
                Some("d1"),
            ),
            (
                tr!("D7 (so far)"),
                ret(&s.d7_today),
                tr!(
                    "{returned}/{cohort} · full day {v3}",
                    returned = s.d7_today.returned,
                    cohort = s.d7_today.cohort,
                    v3 = ret(&s.d7)
                ),
                tr!(
                    "New players of 7 days ago who came back today; full day = 8 days ago, back yesterday"
                ),
                Some("d7"),
            ),
        ];
        let flow = live_tiles(tiles, &grades);
        bx.append(&flow);

        // Players online, last hour.
        let area = gtk::DrawingArea::new();
        area.set_content_height(90);
        area.set_tooltip_text(Some(tr!("Players online, last 60 minutes")));
        let from = t - 3600;
        area.set_draw_func(move |a, cr, w, h| {
            let fg = a.color();
            let (w, h) = (w as f64, h as f64);
            let max = series.iter().map(|p| p.1).max().unwrap_or(0).max(1) as f64;
            cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.5);
            cr.set_font_size(10.0);
            cr.move_to(2.0, 10.0);
            let _ = cr.show_text(&format!("{max:.0}"));
            cr.move_to(2.0, h - 2.0);
            let _ = cr.show_text(tr!("−60 min"));
            let x = |t: i64| 30.0 + (t - from) as f64 / 3600.0 * (w - 34.0);
            let y = |n: i64| h - 14.0 - n as f64 / max * (h - 24.0);
            let (r, g, b) = COLORS[0];
            cr.set_source_rgba(r, g, b, 1.0);
            cr.set_line_width(2.0);
            for (i, p) in series.iter().enumerate() {
                if i == 0 {
                    cr.move_to(x(p.0), y(p.1));
                } else {
                    cr.line_to(x(p.0), y(p.1));
                }
            }
            let _ = cr.stroke();
        });
        bx.append(&area);

        // Today's funnels, events and currencies.
        let mut lines: Vec<String> = vec![];
        for f in &s.funnels {
            let first = f.steps.first().map(|x| x.count).unwrap_or(0).max(1) as f64;
            let steps: Vec<String> = f
                .steps
                .iter()
                .map(|x| {
                    format!(
                        "{} {} ({:.0} %)",
                        x.label,
                        x.count,
                        x.count as f64 * 100.0 / first
                    )
                })
                .collect();
            lines.push(format!("{}: {}", f.name, steps.join(" → ")));
        }
        if !s.events.is_empty() {
            let ev: Vec<String> = s
                .events
                .iter()
                .take(8)
                .map(|e| format!("{} {}", e.name, e.count))
                .collect();
            lines.push(tr!("Events: {v1}", v1 = ev.join(" · ")));
        }
        for c in &s.economy {
            lines.push(tr!(
                "{currency}: +{earned} earned, −{spent} spent",
                currency = c.currency,
                earned = c.earned,
                spent = c.spent
            ));
        }
        if !lines.is_empty() {
            let l = gtk::Label::new(Some(&tr!("Today · {v1}", v1 = lines.join("\n"))));
            l.set_xalign(0.0);
            l.set_wrap(true);
            l.set_selectable(true);
            bx.append(&l);
        }
    }

    /// `rovibe stats fetch` in the background; `quiet` for the automatic fetch on start.
    pub fn fetch(self: &Rc<Self>, quiet: bool) {
        if self.fetching.replace(true) {
            return;
        }
        let args: Vec<String> = match self.selected() {
            Some(g) if !quiet => vec!["stats".into(), "fetch".into(), "--game".into(), g.slug],
            _ => vec!["stats".into(), "fetch".into(), "--all".into()],
        };
        self.fetch_btn.set_sensitive(false);
        self.status.set_text(tr!("Fetching from Roblox…"));
        let me = self.clone();
        run_rovibe(args, move |r| {
            me.fetching.set(false);
            me.fetch_btn.set_sensitive(true);
            match r {
                Ok(v) => {
                    if !quiet {
                        let n: u64 = v
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|x| x["points"].as_u64())
                            .sum();
                        let errs: Vec<String> = v
                            .as_array()
                            .into_iter()
                            .flatten()
                            .flat_map(|x| {
                                x["errors"]
                                    .as_object()
                                    .into_iter()
                                    .flatten()
                                    .map(|(k, e)| format!("{k}: {}", e.as_str().unwrap_or("")))
                                    .chain(x["error"].as_str().map(str::to_string))
                                    .collect::<Vec<_>>()
                            })
                            .collect();
                        (me.toast)(&if errs.is_empty() {
                            tr!("{n} values fetched", n)
                        } else {
                            tr!("{n} values fetched; {v1}", n, v1 = errs[0])
                        });
                    }
                }
                Err(e) if !quiet => (me.toast)(&e),
                Err(_) => {}
            }
            me.reload();
        });
    }

    /// The window starts: fetch when there is a key and the last fetch is old.
    pub fn maybe_auto_fetch(self: &Rc<Self>) {
        let hours = self.ctx.borrow().config.stats.auto_fetch_hours;
        if hours == 0 || std::env::var_os("ROVIBE_NO_AUTO_FETCH").is_some() || !self.has_key() {
            return;
        }
        let stale = {
            let ctx = self.ctx.borrow();
            let list = games::list(&ctx.db, None).unwrap_or_default();
            list.iter().filter(|g| g.universe_id.is_some()).any(|g| {
                stats::last_fetch(&ctx.db, g.id)
                    .ok()
                    .flatten()
                    .is_none_or(|f| now() - f.at > hours as i64 * 3600)
            })
        };
        if stale {
            self.fetch(true);
        }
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
        let specs: [(&str, &str, &str, &str); 5] = [
            (
                "analytics",
                tr!("Stats (analytics)"),
                tr!("Not set: RoVibe cannot read your games' stats"),
                tr!("API system universe-analytics, operation read, on your experiences."),
            ),
            (
                "live",
                tr!("Live stats (optional)"),
                tr!("Not set: live stats use the analytics key, if it has these permissions too"),
                tr!(
                    "API systems memory-store (queue: dequeue, discard; sorted map: write) and universe-datastores \
                 (objects: list, read, delete), on your experiences. Or add them to the analytics key and \
                 leave this empty."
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
                    "Not set: agents cannot run Luau tests in the cloud or manage events and thumbnails"
                ),
                tr!(
                    "API systems luau-execution-sessions (write), game events (universe.event: read, write) and \
                 assets (asset: read, write), on your experiences. Agents then ask you before each call."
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
            if saved.iter().any(|s| s.starts_with("analytics")) {
                me.fetch(false);
            }
        });
        d.present(Some(&self.root));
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

/// (label, value, under it, help, graded key) of a Live tile.
type LiveTile<'a> = (&'a str, String, String, &'a str, Option<&'a str>);

/// The Live tiles, coloured by their grade for Roblox's recommendations.
fn live_tiles(tiles: Vec<LiveTile>, grades: &[live::Graded]) -> gtk::FlowBox {
    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_max_children_per_line(4);
    flow.set_min_children_per_line(3);
    flow.set_column_spacing(12);
    flow.set_row_spacing(12);
    flow.set_homogeneous(true);
    for (label, value, sub, help, key) in tiles {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 2);
        card.add_css_class("card");
        card.add_css_class("rv-tile");
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let l = gtk::Label::new(Some(label));
        l.add_css_class("dim-label");
        l.set_xalign(0.0);
        l.set_hexpand(true);
        top.append(&l);
        let graded = key.and_then(|k| grades.iter().find(|g| g.key == k));
        let mut tip = help.to_string();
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
        let v = gtk::Label::new(Some(&value));
        v.add_css_class("title-1");
        v.set_xalign(0.0);
        let d = gtk::Label::new(Some(&sub));
        d.add_css_class("caption");
        d.add_css_class("dim-label");
        d.set_xalign(0.0);
        d.set_ellipsize(gtk::pango::EllipsizeMode::End);
        card.append(&top);
        card.append(&v);
        card.append(&d);
        card.set_tooltip_text(Some(&tip));
        flow.insert(&card, -1);
    }
    flow
}

impl StatsPage {
    /// The Live section over the last days: tiles, one row per day, players online, and the period's
    /// funnels, events and currencies.
    fn live_period(self: &Rc<Self>, bx: &gtk::Box, game_id: i64, p: &live::Period) {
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
            (
                tr!("Players"),
                tot.players.to_string(),
                tr!(
                    "{new} new · {sessions} sessions",
                    new = tot.new_players,
                    sessions = tot.sessions
                ),
                tr!("Different players over the days shown; new = first session RoVibe knows of"),
                None,
            ),
            (
                tr!("Peak online"),
                p.peak_online.to_string(),
                tr!("most players at once").to_string(),
                tr!("The most players on the game's servers at the same time"),
                None,
            ),
            (
                tr!("Average playtime"),
                live::duration(p.playtime_per_player_day_s()),
                tr!("per player and day").to_string(),
                tr!(
                    "Time played per player on each day they played (Roblox's « playtime per user », a key signal \
                     of its recommendations, counted up to 60 min a day)"
                ),
                Some("playtime"),
            ),
            (
                tr!("Average session"),
                live::duration(tot.avg_session_s),
                tr!("{sessions} sessions", sessions = tot.sessions),
                tr!("Average length of one session (join to leave), over the finished sessions"),
                Some("session"),
            ),
            (
                tr!("Bounce"),
                pct(tot.bounce()),
                tr!(
                    "{bounced} of {bounce_base} new players",
                    bounced = tot.bounced,
                    bounce_base = tot.bounce_base
                ),
                tr!(
                    "Share of new players whose first session lasted less than 60 seconds (Roblox's « first-play \
                     bounce », a negative signal of its recommendations)"
                ),
                Some("bounce"),
            ),
            (
                tr!("D1"),
                ret(&p.d1),
                tr!(
                    "{returned}/{cohort} back the next day",
                    returned = p.d1.returned,
                    cohort = p.d1.cohort
                ),
                tr!("New players who came back the next day, over the full days shown"),
                Some("d1"),
            ),
            (
                tr!("D7"),
                ret(&p.d7),
                tr!(
                    "{returned}/{cohort} back 7 days later",
                    returned = p.d7.returned,
                    cohort = p.d7.cohort
                ),
                tr!("New players of 8 to 14 days ago who came back 7 days after their first day"),
                Some("d7"),
            ),
        ];
        bx.append(&live_tiles(tiles, &grades));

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

        // One row per day, today last.
        let grid = gtk::Grid::new();
        grid.set_column_spacing(18);
        grid.set_row_spacing(4);
        grid.add_css_class("card");
        grid.add_css_class("rv-tile");
        let heads = [
            tr!("Day"),
            tr!("Players"),
            tr!("New"),
            tr!("Sessions"),
            tr!("Playtime / player"),
            tr!("Session"),
            tr!("Bounce"),
            tr!("D1"),
            tr!("Peak"),
        ];
        for (c, h) in heads.iter().enumerate() {
            let l = gtk::Label::new(Some(h));
            l.add_css_class("dim-label");
            l.add_css_class("caption");
            l.set_xalign(if c == 0 { 0.0 } else { 1.0 });
            grid.attach(&l, c as i32, 0, 1, 1);
        }
        for (r, d) in p.per_day.iter().enumerate() {
            let n = &d.numbers;
            let day = {
                let t = d.day_start + 43200;
                glib::DateTime::from_unix_local(t)
                    .ok()
                    .and_then(|x| x.format("%a %d/%m").ok())
                    .map(|x| x.to_string())
                    .unwrap_or_default()
            };
            let cells = [
                day,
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
        let series = live::online_series(&self.ctx.borrow().db, game_id, p.from, p.now + 60, 3600)
            .unwrap_or_default();
        let area = gtk::DrawingArea::new();
        area.set_content_height(110);
        area.set_tooltip_text(Some(tr!("Players online, most of each hour")));
        let (from, to) = (p.from, p.now);
        let starts: Vec<i64> = p.per_day.iter().map(|d| d.day_start).collect();
        area.set_draw_func(move |a, cr, w, h| {
            let fg = a.color();
            let (w, h) = (w as f64, h as f64);
            let max = series.iter().map(|p| p.1).max().unwrap_or(0).max(1) as f64;
            let span = (to - from).max(1) as f64;
            let x = |t: i64| 30.0 + (t - from) as f64 / span * (w - 34.0);
            let y = |n: i64| h - 14.0 - n as f64 / max * (h - 24.0);
            cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.5);
            cr.set_font_size(10.0);
            cr.move_to(2.0, 10.0);
            let _ = cr.show_text(&format!("{max:.0}"));
            // Midnights.
            cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.15);
            cr.set_line_width(1.0);
            for &d in starts.iter().skip(1) {
                cr.move_to(x(d), 4.0);
                cr.line_to(x(d), h - 12.0);
            }
            let _ = cr.stroke();
            let (r, g, b) = COLORS[0];
            cr.set_source_rgba(r, g, b, 1.0);
            cr.set_line_width(2.0);
            // An hour without any count (no server, or nothing recorded) breaks the line.
            let mut prev: Option<i64> = None;
            for p in &series {
                if prev.is_some_and(|q| p.0 - q <= 3600) {
                    cr.line_to(x(p.0), y(p.1));
                } else {
                    cr.move_to(x(p.0), y(p.1));
                }
                prev = Some(p.0);
            }
            let _ = cr.stroke();
        });
        bx.append(&area);

        // The period's funnels, events and currencies.
        let mut lines: Vec<String> = vec![];
        for f in &p.funnels {
            let first = f.steps.first().map(|x| x.count).unwrap_or(0).max(1) as f64;
            let steps: Vec<String> = f
                .steps
                .iter()
                .map(|x| {
                    format!(
                        "{} {} ({:.0} %)",
                        x.label,
                        x.count,
                        x.count as f64 * 100.0 / first
                    )
                })
                .collect();
            lines.push(format!("{}: {}", f.name, steps.join(" → ")));
        }
        if !p.events.is_empty() {
            let ev: Vec<String> = p
                .events
                .iter()
                .take(10)
                .map(|e| format!("{} {}", e.name, e.count))
                .collect();
            lines.push(tr!("Events: {v1}", v1 = ev.join(" · ")));
        }
        for c in &p.economy {
            lines.push(tr!(
                "{currency}: +{earned} earned, −{spent} spent",
                currency = c.currency,
                earned = c.earned,
                spent = c.spent
            ));
        }
        if !lines.is_empty() {
            let l = gtk::Label::new(Some(&tr!(
                "{days} days · {v1}",
                days = p.days,
                v1 = lines.join("\n")
            )));
            l.set_xalign(0.0);
            l.set_wrap(true);
            l.set_selectable(true);
            bx.append(&l);
        }
    }
}
