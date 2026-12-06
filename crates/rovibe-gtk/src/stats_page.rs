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

use crate::dialogs::Shared;
use crate::studio_page::run_rovibe;

const PERIODS: [(u32, &str); 3] = [(28, "28 days"), (90, "90 days"), (365, "1 year")];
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
}

impl StatsPage {
    pub fn new(ctx: Shared, toast: Rc<dyn Fn(&str)>) -> Rc<StatsPage> {
        let game_model = gtk::StringList::new(&["All games"]);
        let game = gtk::DropDown::builder().model(&game_model).build();
        let period = gtk::DropDown::from_strings(&PERIODS.map(|p| p.1));
        let status = gtk::Label::new(None);
        status.add_css_class("dim-label");
        status.set_hexpand(true);
        status.set_xalign(0.0);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let fetch_btn = gtk::Button::with_label("Fetch now");
        fetch_btn.set_tooltip_text(Some("Get the last days from Roblox (also done once a day)"));
        let annotate = gtk::Button::with_label("Annotate…");
        annotate.set_tooltip_text(Some(
            "Mark a day on the charts: a publish, an update, an ad campaign…",
        ));
        let instrument = gtk::Button::with_label("Add Stats module");
        instrument.set_tooltip_text(Some(
            "Add the RoVibe Stats module to the game's code, so its own events, funnels and currency are measured",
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
            .title("No analytics key yet: RoVibe cannot read your games' stats")
            .button_label("Add the key…")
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
        let mut names = vec!["All games".to_string()];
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
        match self.selected() {
            Some(g) => self.show_game(&g),
            None => self.show_overview(),
        }
    }

    fn fetch_status(&self, g: &Game) -> String {
        if g.universe_id.is_none() {
            return "No universe id yet (game settings, or rovibe game edit --universe)".into();
        }
        match stats::last_fetch(&self.ctx.borrow().db, g.id)
            .ok()
            .flatten()
        {
            Some(f) if f.errors.is_empty() => format!("Fetched {}", crate::app::ago(f.at)),
            Some(f) if f.points == 0 => format!(
                "Fetch failed {}: {}",
                crate::app::ago(f.at),
                f.errors.values().next().cloned().unwrap_or_default()
            ),
            Some(f) => format!(
                "Fetched {} · {} series failed: {}",
                crate::app::ago(f.at),
                f.errors.len(),
                f.errors.values().next().cloned().unwrap_or_default()
            ),
            None => "Never fetched".into(),
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Overview

    fn show_overview(self: &Rc<Self>) {
        self.status.set_text("");
        self.status.set_tooltip_text(None);
        self.instrument_btn.set_label("Add Stats module");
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
                    .title("Game stats")
                    .description(
                        "Add a game with its universe id to see its Roblox analytics here.",
                    )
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
        head("Game (7-day averages)", 0);
        for (i, k) in keys.iter().enumerate() {
            head(stats::def(k).map(|d| d.label).unwrap_or(k), i as i32 + 1);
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
                self.instrument_btn.set_label("Stats module ✓");
                self.instrument_btn.set_tooltip_text(Some(&format!(
                    "The game has the RoVibe Stats module ({}). Click to restore missing files and refresh the agents' skill",
                    dir.display()
                )));
            }
            None => {
                self.instrument_btn.set_label("Add Stats module");
                self.instrument_btn.set_tooltip_text(Some(
                    "Add the RoVibe Stats module to the game's code, so its own events, funnels and currency are measured",
                ));
            }
        }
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
            let l = gtk::Label::new(Some(tile.label));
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
                        "{span} <span foreground=\"{}\">{x:+.0} %</span>",
                        if x.abs() < 0.5 {
                            "#999999"
                        } else if good {
                            "#57e389"
                        } else {
                            "#ff7b63"
                        }
                    )
                }
                None => String::new(),
            };
            let d = gtk::Label::new(None);
            d.set_markup(&[delta(tile.delta7, "7 d"), delta(tile.delta28, "28 d")].join("   "));
            d.set_tooltip_text(Some(
                "Average of the last 7 (28) days against the 7 (28) days before",
            ));
            d.add_css_class("caption");
            d.set_xalign(0.0);
            let last = gtk::Label::new(Some(&match &tile.last {
                Some(p) => format!(
                    "7-day avg · {}: {}{}",
                    &p.day[5..],
                    p.value
                        .map(|x| stats::format_value(tile.unit, x, tile.fractions))
                        .unwrap_or_default(),
                    match p.status.as_deref() {
                        Some("Projected") => " (estimate)",
                        Some("NotStatisticallySignificant") => " (too few players)",
                        _ => "",
                    }
                ),
                None => "no data yet".into(),
            }));
            last.add_css_class("caption");
            last.add_css_class("dim-label");
            last.set_xalign(0.0);
            for w in [&l, &v, &d, &last] {
                card.append(w);
            }
            card.set_tooltip_text(Some(tile.help));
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
        let names: Vec<&str> = defs.iter().map(|d| d.label).collect();
        let pick = gtk::DropDown::from_strings(&names);
        let idx = self.chart_def.get().min(defs.len() - 1);
        pick.set_selected(idx as u32);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let ht = gtk::Label::new(Some("Chart"));
        ht.add_css_class("heading");
        head.append(&ht);
        head.append(&pick);
        let help = gtk::Label::new(Some(defs[idx].help));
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
                "No events yet: the game logs its own events through the RoVibe Stats module (button above), \
                 and Roblox shows them a day after a published session."
            } else {
                "No values stored for this period yet."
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
                let l = gtk::Label::new(Some("Funnels (last 28 days)"));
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
            let l = gtk::Label::new(Some("Annotations"));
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
                    rm.set_tooltip_text(Some("Remove this annotation"));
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
                    Unit::Minutes => format!("{v:.decimals$} min"),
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
                                        Some("Projected") => " (estimate)",
                                        Some("NotStatisticallySignificant") => " (too few players)",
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
        self.status.set_text("Fetching from Roblox…");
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
                            format!("{n} values fetched")
                        } else {
                            format!("{n} values fetched; {}", errs[0])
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
            return (self.toast)("Choose a game first");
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
                            "added: ask an agent to set the game's onboarding steps"
                        } else {
                            "is already there"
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
            Store::Env => "from its ROVIBE_KEY_… variable",
            Store::SecretService => "saved in the desktop keyring",
            Store::File => "saved in a private file",
        };
        // (key, title, without it, how to create it)
        let specs: [(&str, &str, &str, &str); 4] = [
            (
                "analytics",
                "Stats (analytics)",
                "Not set: RoVibe cannot read your games' stats",
                "API system universe-analytics, operation read, on your experiences.",
            ),
            (
                "agent-save",
                "Saved versions (agents)",
                "Not set: agents cannot upload Saved versions (players never see those)",
                "API system universe-places, operation write, on your experiences. The Publish dialog \
                 (Ctrl+Shift+P) uses it too, after you confirm.",
            ),
            (
                "agent-cloud",
                "Cloud actions for agents (optional)",
                "Not set: agents cannot run Luau tests in the cloud or manage events and thumbnails",
                "API systems luau-execution-sessions (write), game events (universe.event: read, write) and \
                 assets (asset: read, write), on your experiences. Agents then ask you before each call.",
            ),
            (
                "datastore",
                "Data stores (optional)",
                "Not set: the Stats page does not read values your games save",
                "API system universe-datastores, operation read (objects), on your experiences.",
            ),
        ];
        let body = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let intro = gtk::Label::new(Some(
            "Create each key on create.roblox.com › Creator Dashboard › Open Cloud › API Keys, from your own \
             account, also for group games (group keys cannot read analytics or upload places). One key per \
             line below, with only what it needs. Keys never go into the config, the database or the logs.",
        ));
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
                let rm = gtk::Button::with_label("Remove");
                rm.add_css_class("flat");
                rm.set_valign(gtk::Align::Center);
                let (me, p, st) = (self.clone(), paths.clone(), state.clone());
                rm.connect_clicked(move |b| {
                    match secrets::remove(&p, key) {
                        Ok(_) => {
                            st.set_title(unset);
                            b.set_visible(false);
                            (me.toast)(&format!("{title} key removed"));
                        }
                        Err(e) => (me.toast)(&format!("{e:#}")),
                    }
                    me.reload();
                });
                state.add_suffix(&rm);
            }
            let entry = adw::PasswordEntryRow::builder()
                .title(if current.is_some() {
                    "Replace with a new key"
                } else {
                    "Paste the key here"
                })
                .build();
            group.add(&state);
            group.add(&entry);
            body.append(&group);
            entries.push((key, entry));
        }
        let publish = gtk::Label::new(Some(
            "Publishing to players (Ctrl+Shift+P) uses the Saved versions key too, after you confirm in the \
             Publish dialog; agents' tools can only send Saved versions.",
        ));
        publish.set_wrap(true);
        publish.set_xalign(0.0);
        publish.add_css_class("dim-label");
        publish.add_css_class("caption");
        body.append(&publish);

        let d = adw::Dialog::builder()
            .title("API keys")
            .content_width(560)
            .content_height(680)
            .build();
        let header = adw::HeaderBar::new();
        let ok = gtk::Button::with_label("Save");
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
            (me.toast)(&format!("Key saved: {}", saved.join(", ")));
            me.reload();
            if saved.iter().any(|s| s.starts_with("analytics")) {
                me.fetch(false);
            }
        });
        d.present(Some(&self.root));
    }

    fn annotate_dialog(self: &Rc<Self>) {
        let Some(g) = self.selected() else {
            return (self.toast)("Choose a game first");
        };
        let day = adw::EntryRow::builder()
            .title("Day (YYYY-MM-DD)")
            .text(today())
            .build();
        let kinds = gtk::StringList::new(&stats::ANNOTATION_KINDS);
        let kind = adw::ComboRow::builder().title("Kind").model(&kinds).build();
        let text = adw::EntryRow::builder().title("What happened").build();
        let (d, ok) = self.dialog(
            &format!("Annotate « {} »", g.name),
            &[day.upcast_ref(), kind.upcast_ref(), text.upcast_ref()],
            "Add",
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
